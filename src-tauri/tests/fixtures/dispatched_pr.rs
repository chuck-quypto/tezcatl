// A published run saved by Stage 5, before there was a follow-through table.
pub fn published(data: &std::path::Path, repo: &str, number: u64, at: i64) {
    use rusqlite::{params, Connection};
    let db = Connection::open(data.join("projects.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE IF NOT EXISTS work_orders(id INTEGER PRIMARY KEY AUTOINCREMENT,key TEXT NOT NULL,state TEXT NOT NULL,body TEXT NOT NULL,created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS dispatch_runs(id INTEGER PRIMARY KEY AUTOINCREMENT,order_id INTEGER NOT NULL,repo TEXT NOT NULL,harness TEXT NOT NULL,started INTEGER NOT NULL,ended INTEGER,outcome TEXT NOT NULL,detail TEXT NOT NULL DEFAULT '',url TEXT);").unwrap();
    let body =
        serde_json::json!({"repo":repo,"task":"Add export","harness":"Codex","state":"finished"});
    db.execute(
        "INSERT INTO work_orders(key,state,body,created) VALUES('export','finished',?1,?2)",
        params![body.to_string(), at],
    )
    .unwrap();
    db.execute(
        "INSERT INTO dispatch_runs(order_id,repo,harness,started,ended,outcome,detail,url)
        VALUES(?1,?2,'Codex',?3,?3,'published','Added CSV export and tested empty files.',?4)",
        params![
            db.last_insert_rowid(),
            repo,
            at,
            format!("https://github.com/{repo}/pull/{number}")
        ],
    )
    .unwrap();
}
