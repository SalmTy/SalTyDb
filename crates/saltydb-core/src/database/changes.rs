//! The cell changes that are still in the write-ahead logs, as the
//! transaction log shows them: every one of them, log by log, or the
//! latest read from the end of the logs. The logs are read while they are
//! written and while checkpoints take their segments (`LogReader`'s live
//! readers).

use super::*;

impl Database {
    /// The cell changes still in the write-ahead logs (since the last
    /// checkpoint), log by log, oldest first; `each` returns false to stop.
    /// Only what a log record holds is given: the user where the record
    /// names one, the old value only with `Engine.LogOldValues`.
    /// Changes to cubes or elements deleted since are passed over.
    pub fn logged_changes(&self, mut each: impl FnMut(LoggedChange) -> bool) -> Result<()> {
        for (shard, path, upto) in self.change_logs() {
            let reader = LogReader::open_live(&path, 0, upto)?;
            if !self.logged_changes_of(shard, reader, &mut each)? {
                break;
            }
        }
        Ok(())
    }

    /// What a page of the latest `most` cell changes is made from, by time
    /// (`by_time`) or by LSN, latest first: of each log (the catalog's, then
    /// each shard's), oldest first, the changes of its latest times (or
    /// records) that together are `most` or more, the first `most` of each
    /// time. Among changes of one time the earlier in the log come first on
    /// such a page, as they do when every change is put in order: the first
    /// of a time are kept, not its last. The logs are read from their
    /// newest segment back, and no further than it takes. (Every record of
    /// every segment was read for the five latest changes: 7.6 s over 21 MB
    /// of log.)
    pub fn logged_changes_latest(
        &self,
        most: usize,
        by_time: bool,
        mut each: impl FnMut(LoggedChange) -> bool,
    ) -> Result<()> {
        let most = most.max(1);
        let group = |c: &LoggedChange| if by_time { c.time_us } else { c.lsn };
        for (shard, path, last) in self.change_logs() {
            // (Segment by segment from the newest, each read forward.)
            let mut parts: Vec<std::collections::VecDeque<(u64, Vec<LoggedChange>)>> = Vec::new();
            let (mut found, mut upto) = (0usize, last);
            for (first, segment) in crate::wal::list_segments(&path)?.into_iter().rev() {
                let after = first.saturating_sub(1);
                if after >= upto {
                    continue;
                }
                // The segment by itself, as it is now. One that a checkpoint
                // took since the segments were listed ends the way back:
                // what it and those before it held is in no log any more.
                // (Looked for again by the LSN before its first, a segment
                // that had gone meanwhile left the reader at a later one: an
                // error of a gap in the log, to whoever asked for the latest
                // changes while a checkpoint was written.)
                let reader = LogReader::open_segment_live(&segment, upto);
                let mut part: std::collections::VecDeque<(u64, Vec<LoggedChange>)> = Default::default();
                let (mut kept, mut let_go) = (0usize, false);
                let read = self.logged_changes_of(shard, reader, &mut |c| {
                    let key = group(&c);
                    match part.back_mut() {
                        Some((k, of)) if *k == key => {
                            if of.len() < most {
                                of.push(c);
                                kept += 1;
                            }
                        }
                        _ => {
                            part.push_back((key, vec![c]));
                            kept += 1;
                        }
                    }
                    // The oldest times go once the later ones are enough.
                    while part.len() > 1 && kept - part[0].1.len() >= most {
                        kept -= part.pop_front().map_or(0, |(_, of)| of.len());
                        let_go = true;
                    }
                    true
                });
                // (Taken by a checkpoint before it was read, or while.)
                let gone = !segment.exists();
                match read {
                    Ok(_) => {}
                    Err(_) if gone => break,
                    Err(e) => return Err(e),
                }
                if gone && kept == 0 {
                    break;
                }
                found += kept;
                parts.push(part);
                upto = after;
                // (Enough, and the segment's first time is not among them:
                // a time that began in the segment before would have its
                // first changes there.)
                if found >= most && let_go {
                    break;
                }
            }
            for c in parts.into_iter().rev().flatten().flat_map(|(_, of)| of) {
                if !each(c) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// The logs that hold cell changes: the catalog's and each shard's,
    /// with the last record each has written.
    fn change_logs(&self) -> Vec<(Option<u32>, PathBuf, u64)> {
        let mut logs = vec![(None, self.config.storage.data_directory.clone(), self.wal.last_lsn())];
        for id in self.shards.existing() {
            let upto = self.shards.logs.read().get(&id).map_or(u64::MAX, |l| l.last_lsn());
            logs.push((Some(id), self.shards.dir(id), upto));
        }
        logs
    }

    /// The cell changes of the records a reader of one log gives.
    /// `false`: `each` asked for no more.
    fn logged_changes_of(
        &self,
        shard: Option<u32>,
        mut reader: LogReader,
        each: &mut dyn FnMut(LoggedChange) -> bool,
    ) -> Result<bool> {
        let model = self.model();
        let dir = self.config.storage.data_directory.clone();
        {
            while let Some(record) = reader.next_record()? {
                let mut go = true;
                let mut visit = |ops: &[Op], whose: &dyn Fn(usize) -> Option<String>| {
                    // What the cells held before the record (`Op::OldValues`),
                    // moved on by each write of it read in turn.
                    let mut held: HashMap<(NameKey, &[ElementId]), CellValue> = HashMap::new();
                    for op in ops {
                        if let Op::OldValues { cube, cells } = op {
                            for w in cells {
                                held.entry((NameKey::new(cube), &w.coords[..])).or_insert_with(|| w.value.clone());
                            }
                        }
                    }
                    for (at, op) in ops.iter().enumerate() {
                        let Some((cube, cells)) = op.cell_writes() else { continue };
                        let Ok(c) = model.cube(cube) else { continue };
                        let Ok(dims) = model.cube_dims(c) else { continue };
                        for w in cells {
                            if !go {
                                return;
                            }
                            let names: Option<Vec<String>> = dims
                                .iter()
                                .zip(&w.coords)
                                .map(|(d, id)| d.element(*id).map(|_| d.element_name(*id).to_string()))
                                .collect();
                            let Some(tuple) = names.filter(|t| t.len() == dims.len()) else { continue };
                            let old_value = match held.get_mut(&(NameKey::new(cube), &w.coords[..])) {
                                Some(was) => {
                                    let before = was.clone();
                                    *was = match (op.adds(), &before, &w.value) {
                                        (true, CellValue::Number(a), CellValue::Number(b)) => CellValue::Number(a + b),
                                        _ => w.value.clone(),
                                    };
                                    Some(before)
                                }
                                None => None,
                            };
                            go = each(LoggedChange {
                                shard,
                                lsn: record.lsn,
                                time_us: record.timestamp_us,
                                cube: c.name().to_string(),
                                tuple,
                                value: w.value.clone(),
                                increment: op.adds(),
                                user: whose(at),
                                old_value,
                            });
                        }
                    }
                };
                visit(&record.ops, &|at| record.user_of(at).map(str::to_string));
                // Cells too many for one record are in a file of their own.
                for (spilled_at, op) in record.ops.iter().enumerate() {
                    if let Op::SpilledCells { file, .. } = op {
                        let spilled = dir.join(file);
                        if spilled.exists() {
                            crate::wal::read_frames(&spilled, |ops| {
                                visit(&ops, &|_| record.user_of(spilled_at).map(str::to_string));
                                Ok(())
                            })?;
                        }
                    }
                }
                if !go {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}
