//! Security and cluster actions: application tokens, the access review, a
//! user forgotten, and the cluster's own actions.

use super::*;

/// A user's application tokens, without their secrets: the user's own, or
/// anyone's for security administrators.
pub(super) fn api_tokens(u: &saltydb_core::security::UserInfo, call: &Call<'_>) -> R<Reply> {
    let prefix = call.prefix;
    let p = principal();
    if !u.name.eq_ignore_ascii_case(&p.user) && !p.can_manage_security() {
        return Err(Error::denied(Denial::NoAdmin).into());
    }
    let value: Vec<Value> = u.tokens.iter().map(|t| api_token_json(&u.name, t)).collect();
    Ok(Reply::json(
        200,
        json!({ "@odata.context": format!("{prefix}$metadata#Collection(saltydb.ApiToken)"), "value": value }),
    ))
}

/// A new application token for a user; its secret is shown this once.
pub(super) fn create_api_token(
    db: &mut dyn Backend,
    u: &saltydb_core::security::UserInfo,
    call: &Call<'_>,
) -> R<Reply> {
    let Call { prefix, body, .. } = *call;
    let body = parse_body(body)?;
    let current = body.get("CurrentPassword");
    let token_name =
        body.get("Name").and_then(Value::as_str).ok_or_else(|| bad_request("'Name' is required"))?.trim().to_string();
    let days = match body.get("ExpiresInDays") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_f64().filter(|d| *d > 0.0).ok_or_else(|| bad_request("'ExpiresInDays' must be a positive number"))?,
        ),
    };
    let (secret, mut record) = crate::auth::new_api_token(&token_name, days);
    // (A token cannot make itself last by making another.)
    if let Some(latest) = call.svc.means.token_ends {
        record.expires_ms = Some(record.expires_ms.map_or(latest, |ends| ends.min(latest)));
    }
    let make = Op::CreateApiToken { user: u.name.clone(), token: record.clone() };
    credentials::may_change(&*db, call.svc, &db.model(), &make)?;
    credentials::ask_current(&*db, call.svc, u, current, false, "make a token")?;
    db.execute(vec![make])?;
    let mut v = api_token_json(&u.name, &record);
    v["Token"] = json!(secret);
    prepend_context(&mut v, format!("{prefix}$metadata#saltydb.ApiToken"));
    Ok(Reply::json(201, v))
}

/// A user's application token revoked.
pub(super) fn revoke_api_token(
    db: &mut dyn Backend,
    u: &saltydb_core::security::UserInfo,
    call: &Call<'_>,
) -> R<Reply> {
    let body = call.body;
    let body = parse_body(body)?;
    let id = body.get("ID").and_then(Value::as_str).ok_or_else(|| bad_request("'ID' is required"))?;
    db.execute(vec![Op::DeleteApiToken { user: u.name.clone(), id: id.to_string() }])?;
    Ok(Reply::no_content())
}

/// Who may do what, for a periodic review of access (regulatory R18):
/// every user with its groups and administrator roles and the rights they
/// give on each cube, dimension, process and chore (those without a right
/// are left out), and where rights are set finer than that (per element,
/// per cell). For administrators and security administrators.
pub(super) fn access_review(model: &Model) -> R<Reply> {
    use saltydb_core::security::{self, Level, Principal};
    let p = principal();
    if !(p.admin || p.can_manage_security()) {
        return Err(Error::denied(Denial::NoAdmin).into());
    }
    let rights = |names: Vec<&str>, of: &dyn Fn(&str) -> Level| -> Value {
        let held: Map<String, Value> =
            names.into_iter().filter_map(|n| of(n).name().map(|l| (n.to_string(), l.into()))).collect();
        Value::Object(held)
    };
    let model_objects = |n: &&str| !n.starts_with('}');
    let members = p.memberships(model);
    let users: Vec<Value> = model
        .users()
        .map(|u| {
            let who = Principal::among(model, &u.name, &members);
            let who = who.unwrap_or_else(|| Principal::new(u.name.clone(), Vec::new(), false));
            let who = who.beside(&p);
            // (The configured administrator is one outside `ADMIN` too.)
            let roles: Vec<&str> = security::DEFAULT_GROUPS
                .iter()
                .copied()
                .filter(|g| who.in_group(g) || (who.admin && g.eq_ignore_ascii_case(security::ADMIN)))
                .collect();
            json!({
                "Name": u.name,
                "Enabled": u.enabled,
                "Groups": who.groups,
                "Roles": roles,
                "ApplicationTokens": u.tokens.len(),
                "LastActive": iso_ms(u.last_active_ms),
                "PasswordSet": u.password_set_ms.map(iso_ms),
                "Cubes": rights(model.cubes().map(|c| c.name()).filter(model_objects).collect(), &|n| who.cube_level(model, n)),
                "Dimensions": rights(model.dimensions().map(|d| d.name()).filter(model_objects).collect(), &|n| who.dimension_level(model, n)),
                "Processes": rights(model.processes().map(|x| x.name.as_str()).collect(), &|n| who.process_level(model, n)),
                "Chores": rights(model.chores().map(|x| x.name.as_str()).collect(), &|n| who.chore_level(model, n)),
            })
        })
        .collect();
    let finer = |prefix: &str| -> Vec<String> {
        model.cubes().filter_map(|c| c.name().strip_prefix(prefix).map(str::to_string)).collect()
    };
    let problems: Vec<Value> = security::misshapen_cubes(model)
        .into_iter()
        .map(|(cube, what)| json!({ "Cube": cube, "Message": what }))
        .collect();
    Ok(Reply::json(
        200,
        json!({
            "@odata.context": "$metadata#saltydb.AccessReview",
            "Users": users,
            "ElementSecurity": finer(security::ELEMENT_SECURITY_PREFIX),
            "CellSecurity": finer(security::CELL_SECURITY_PREFIX),
            "Problems": problems,
        }),
    ))
}

/// `saltydb.ForgetUser` (`{"Name": "..."}`): a deleted user's name replaced
/// by a stand-in made for the occasion (`erased-` and ten random hex
/// digits, kept nowhere with the name) in the audit log, whose chain is made
/// again, in the event log's files the server no longer writes to, and as
/// the author of annotations. The write-ahead log segments that still name
/// the user go with the next checkpoint (`saltydb.PurgeDeleted` takes one
/// at once).
pub(super) fn forget_user(db: &mut dyn Backend, svc: &Services, body: &Value) -> R<Reply> {
    use saltydb_core::NameKey;
    let name = body
        .get("Name")
        .and_then(Value::as_str)
        .filter(|n| !n.trim().is_empty())
        .ok_or_else(|| bad_request("'Name' is required"))?;
    // (Each node keeps logs of its own.)
    if svc.cluster.is_some() {
        return Err(bad_request("not on a cluster: a name is forgotten on a single server"));
    }
    let database = db.database().ok_or_else(|| bad_request("not inside a transaction"))?.clone();
    if database.model().user(name).is_some() {
        return Err(bad_request(format!("'{name}' is a user: delete the user first")));
    }
    // (The event log is the whole server's.)
    for other in svc.config.databases.iter().filter(|d| NameKey::new(&d.name) != NameKey::new(database.name())) {
        let there = (svc.resolve)(&other.name)?;
        if there.model().user(name).is_some() {
            return Err(bad_request(format!(
                "'{name}' is a user of the database '{}' of this server, whose event log they share: it is not forgotten while they are",
                other.name
            )));
        }
    }
    let stand_in = format!("erased-{}", crate::auth::random_id(10, b"0123456789abcdef"));
    let key = NameKey::new(name);
    let is = |n: &str| NameKey::new(n) == key;
    let mut annotations = 0;
    for a in database.model().annotations().iter() {
        if !(is(&a.creator) || a.updated_by.as_deref().is_some_and(is)) {
            continue;
        }
        let mut a = (**a).clone();
        if is(&a.creator) {
            a.creator.clone_from(&stand_in);
        }
        if a.updated_by.as_deref().is_some_and(is) {
            a.updated_by = Some(stand_in.clone());
        }
        // (One whose cell is gone stays as it is, and is not counted.)
        if Database::execute(&database, vec![Op::SetAnnotation { annotation: a }]).is_ok() {
            annotations += 1;
        }
    }
    let (entries, from) = database.rewrite_audit_log(|e| {
        let mut hit = false;
        if is(&e.user) {
            e.user.clone_from(&stand_in);
            hit = true;
        }
        // The object name only where it names a user (a user's entries, a
        // refused request's path): a cube, dimension or process of the same
        // name keeps its own.
        let names_user = matches!(e.object_type.as_str(), "User" | "Request");
        let texts = if names_user { vec![&mut e.object_name, &mut e.description] } else { vec![&mut e.description] };
        for text in texts {
            if let Some(new) = saltydb_core::audit::replace_name(text, name, &stand_in) {
                *text = new;
                hit = true;
            }
        }
        hit
    })?;
    let (lines, left) = crate::logs::forget_name(name, &stand_in)
        .map_err(|e| Reply::error(500, "500", format!("the event log: {e}")))?;
    let chain = from.map_or(String::new(), |id| format!(" (its chain made again from entry {id})"));
    database.audit_event(
        &principal().user,
        "User",
        &stand_in,
        format!(
            "A deleted user's name replaced by {stand_in}: {entries} audit log entries{chain}, {lines} event log lines, {annotations} annotations"
        ),
    );
    Ok(Reply::json(
        200,
        json!({
            "@odata.context": "$metadata#saltydb.ForgetUser",
            "StandIn": stand_in,
            "AuditLogEntries": entries,
            "ChainFrom": from,
            "EventLogLines": lines,
            "EventLogLeft": left.map(|p| p.display().to_string()),
            "Annotations": annotations,
        }),
    ))
}

/// `saltydb.DeclareNodeLost`: `{"Id": "b", "Preview": true}` tells what would
/// be done, `{"Id": "b", "Number": 2, "Confirm": "b is lost for good"}` does it
/// (see `cluster::lost`). Nothing is done where the request is not whole.
fn declare_node_lost(cluster: &crate::cluster::Cluster, user: &str, body: &Value) -> R<Reply> {
    let not = |why: String| -> R<Reply> { Err(bad_request(format!("Nothing was changed. {why}"))) };
    let Some(fields) = body.as_object() else { return not("The request is a JSON object.".into()) };
    if let Some(k) = fields.keys().find(|k| !matches!(k.as_str(), "Id" | "Number" | "Preview" | "Confirm")) {
        return not(format!("'{k}' is no property of this request: it takes Id, Number, Preview and Confirm."));
    }
    let Some(id) = fields.get("Id").and_then(Value::as_str).filter(|id| !id.is_empty()) else {
        return not("'Id' is required.".into());
    };
    let number = match fields.get("Number") {
        None => None,
        Some(n) => match n.as_u64() {
            Some(n) => Some(n),
            None => return not("'Number' is the number of a node.".into()),
        },
    };
    let preview = match fields.get("Preview") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return not("'Preview' is true or false.".into()),
    };
    let confirm = match fields.get("Confirm") {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return not("'Confirm' is a sentence.".into()),
    };
    if preview && confirm.is_some() {
        return not("Send either Preview or Confirm.".into());
    }
    if !preview && (confirm.is_none() || number.is_none()) {
        let send = json!({ "Id": id, "Preview": true });
        return not(format!(
            "Declaring node {id} lost for good cannot be undone. If it still works and is only cut off, stop it first. Send {send} to see what would be done and what to send to do it."
        ));
    }
    let ask = crate::cluster::Declare { id: id.to_string(), number, confirm, user: user.to_string() };
    match cluster.declare_lost(&ask) {
        Ok(answer) => Ok(Reply::json(200, answer)),
        Err(e) => Err(Reply::error(e.status, "278", e.message)),
    }
}

/// The cluster: its status for operations administrators; its membership
/// and where cubes lie for full administrators only.
pub(super) fn cluster_action(db: &mut dyn Backend, name: &str, call: &Call<'_>) -> R<Reply> {
    let Call { svc, body, .. } = *call;
    if name == "saltydb.accessreview" {
        return access_review(&db.model());
    }
    // Membership and where cubes lie (`{"Id": "d", "Address":
    // "host:port"}` / `{"Id": "d"}`) for full administrators only.
    let p = principal();
    let allowed = if name == "saltydb.clusterstatus" { p.can_operate() } else { p.admin };
    if !allowed {
        if name == "saltydb.declarenodelost" {
            tracing::warn!(user = %p.user, "node declared lost for good: refused, as the user is no full administrator");
        }
        return Err(Error::denied(Denial::NoAdmin).into());
    }
    // (The cluster's status is read, not changed.)
    if name != "saltydb.clusterstatus" && !signed_in_lately(&*db, svc) {
        return Err(Error::sign_in_again("This action").into());
    }
    let body = parse_body(body)?;
    if name == "saltydb.forgetuser" {
        return forget_user(db, svc, &body);
    }
    if name == "saltydb.backup" || name == "saltydb.purgedeleted" {
        // (A cluster node is brought back by joining again; its consensus
        // logs hold what a checkpoint here does not reach.)
        if svc.cluster.is_some() {
            return Err(bad_request("not on a cluster: a backup and a purge are taken on a single server"));
        }
        let database = db.database().ok_or_else(|| bad_request("not inside a transaction"))?.clone();
        if name == "saltydb.backup" {
            let r = database.backup()?;
            return Ok(Reply::json(
                200,
                json!({
                    "@odata.context": "$metadata#saltydb.Backup",
                    "Path": r.path.display().to_string(),
                    "Position": r.lsn,
                    "Files": r.files,
                    "Bytes": r.bytes,
                    "ElapsedMs": r.elapsed_ms,
                }),
            ));
        }
        let r = database.purge_deleted()?;
        let left: Vec<String> = r.left.iter().map(|p| p.display().to_string()).collect();
        return Ok(Reply::json(
            200,
            json!({
                "@odata.context": "$metadata#saltydb.Purge",
                "Position": r.lsn,
                "Cubes": r.cubes,
                "Removed": r.removed,
                "Left": left,
                "ElapsedMs": r.elapsed_ms,
            }),
        ));
    }
    if name == "saltydb.rebalance" {
        // `{"Apply": true}` moves cubes; without it, the plan alone.
        let database = db.database().ok_or_else(|| bad_request("not inside a transaction"))?.clone();
        let apply = body.get("Apply").and_then(Value::as_bool).unwrap_or(false);
        // (Planned from where the cubes are, not from where they were.)
        if let Some(cluster) = &svc.cluster {
            cluster.catch_up_catalog(&database)?;
        }
        let moves = database.rebalance(apply)?;
        let value: Vec<Value> =
            moves.iter().map(|m| json!({ "Cube": m.cube, "From": m.from, "To": m.to, "Cells": m.cells })).collect();
        return Ok(Reply::json(
            200,
            json!({ "@odata.context": "$metadata#Collection(saltydb.CubeMove)", "Applied": apply, "value": value }),
        ));
    }
    let cluster = svc.cluster.as_ref().ok_or_else(|| bad_request("this server is not part of a cluster"))?;
    if name == "saltydb.clusterstatus" {
        // The nodes, and who leads the catalog and each shard, as
        // the node asked knows it.
        let mut v = cluster.status(&svc.database);
        prepend_context(&mut v, "$metadata#saltydb.ClusterStatus".to_string());
        return Ok(Reply::json(200, v));
    }
    if name == "saltydb.declarenodelost" {
        return declare_node_lost(cluster, &p.user, &body);
    }
    let id = body.get("Id").and_then(Value::as_str).ok_or_else(|| bad_request("'Id' is required"))?;
    match name {
        "saltydb.addnode" => {
            let address =
                body.get("Address").and_then(Value::as_str).ok_or_else(|| bad_request("'Address' is required"))?;
            cluster.add_node(id, address)?;
        }
        _ => cluster.remove_node(id)?,
    }
    Ok(Reply::no_content())
}
