//! What the audit log says of a command line `ExecuteCommand` is given.

/// The program a command line starts, as the audit log names it: its first
/// word, but for what a shell takes before it: the brackets of a group of
/// commands, and settings of the program's environment (`NAME=value`, the
/// value a password as likely as not). A word that is no plain name of a
/// program, but may hold commands or settings of its own, is not shown.
pub(super) fn program_of(command: &str) -> String {
    // (Only `sh` groups commands with braces, `cmd` with round brackets too.)
    let opens = |c: char| c == '(' || c == '@' || (!cfg!(windows) && matches!(c, '{' | '!'));
    let plain = command.trim_start();
    let mut rest = plain.trim_start_matches(|c: char| opens(c) || c.is_whitespace());
    let grouped = rest.len() < plain.len();
    loop {
        let word = first_word(rest);
        let name = word.split('=').next().unwrap_or_default();
        let name = name.strip_suffix('+').unwrap_or(name);
        let named = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !(named && word.contains('=')) {
            let word = if grouped { word.trim_end_matches([')', '}']) } else { word };
            return match is_plain(word) {
                true => word.chars().take(120).collect(),
                false => "(no plain program name)".into(),
            };
        }
        rest = rest[word.len()..].trim_start();
        if rest.is_empty() {
            return "(settings of the environment alone)".into();
        }
    }
}

/// Whether a word is a program's name or path and nothing else: no command
/// put in its place, no text handed to one, and no `=` but in the name of a
/// file in a folder.
fn is_plain(word: &str) -> bool {
    let sets = word.find('=').is_some_and(|at| !word[..at].contains(['/', '\\']));
    let runs = ["`", "$(", "${", "<(", ">("].iter().any(|s| word.contains(s));
    !(sets || runs || word.starts_with('<'))
}

/// The first word of a command line as a shell parts it: a space in quotes,
/// after a backslash or inside `$(...)` parts nothing.
fn first_word(line: &str) -> &str {
    let (mut quote, mut escaped, mut depth) = (None, false, 0usize);
    let mut before = ' ';
    for (at, c) in line.char_indices() {
        match (quote, c) {
            _ if escaped => escaped = false,
            (Some('\''), '\'') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') if !cfg!(windows) => escaped = true,
            (Some(q), c) if q == c => quote = None,
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '(') if depth > 0 || before == '$' => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            (None, c) if depth == 0 && (c.is_whitespace() || matches!(c, ';' | '&' | '|')) => return &line[..at],
            _ => {}
        }
        before = c;
    }
    line
}

#[cfg(test)]
mod tests {
    use super::program_of;

    #[test]
    fn the_program_of_a_command_line_is_named_without_what_is_set_for_it() {
        for (line, program) in [
            ("psql -h db", "psql"),
            ("  /usr/bin/curl -u me:pw x", "/usr/bin/curl"),
            ("PGPASSWORD=s3cret psql -h db", "psql"),
            ("PGPASSWORD='s3 cret' LANG=C psql", "psql"),
            ("PGPASSWORD=\"s3 'cret\"x psql", "psql"),
            ("A+=s3cret psql", "psql"),
            ("PGPASSWORD=$(cat 's3 cret' | tr a b) psql", "psql"),
            ("PGPASSWORD=`cat s3cret` psql", "psql"),
            ("PGPASSWORD=s3cret", "(settings of the environment alone)"),
            ("load.exe x=s3cret", "load.exe"),
            ("./a=b/run", "./a=b/run"),
            ("\"C:\\Program Files (x86)\\Load\\load.exe\" /x", "\"C:\\Program Files (x86)\\Load\\load.exe\""),
            ("(PGPASSWORD=s3cret psql -h db)", "psql"),
            ("( ( PGPASSWORD=s3cret psql) )", "psql"),
            ("(PGPASSWORD=s3cret)", "(settings of the environment alone)"),
            ("", ""),
        ] {
            assert_eq!(program_of(line), program, "{line}");
        }
        #[cfg(not(windows))]
        for (line, program) in [
            (r"PGPASSWORD=s3\ cret psql", "psql"),
            ("{ PGPASSWORD=s3cret psql; }", "psql"),
            ("! PGPASSWORD=s3cret psql", "psql"),
        ] {
            assert_eq!(program_of(line), program, "{line}");
        }
    }

    /// Regression: a password set inside brackets, or in a command put in the
    /// program's place, was shown with the word.
    #[test]
    fn no_word_that_may_hold_a_password_is_shown() {
        for line in [
            // (What follows a setting that ends its command is no program's name.)
            "PGPASSWORD=s3cret; psql",
            "PGPASSWORD=x;(PGPASSWORD=s3cret psql)",
            "(PGPASSWORD=s3cret psql)",
            ">/tmp/out;(PGPASSWORD=s3cret psql)",
            "$(PGPASSWORD=s3cret which psql) -h db",
            "\"$(PGPASSWORD=s3cret which psql)\" -h db",
            "`PGPASSWORD=s3cret which psql` -h db",
            "${PGPASSWORD:=s3cret} psql",
            "<<<s3cret psql",
            "<(PGPASSWORD=s3cret psql)",
            "\"PGPASSWORD=s3cret\" psql",
            "keys[0]=s3cret psql",
            "@(set PGPASSWORD=s3cret) & psql",
        ] {
            assert!(!program_of(line).contains("s3cret"), "{line}: {}", program_of(line));
        }
    }
}
