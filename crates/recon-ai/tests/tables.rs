//! What the chat is told of a database table: index a small application,
//! then ask as the model does.

use std::fs;

use recon_ai::tools::Tools;
use recon_core::index::{self, IndexOptions};
use serde_json::json;

const API: &str = "from fastapi import FastAPI
from sqlmodel import Session, SQLModel, select

app = FastAPI()


class Item(SQLModel, table=True):
    title: str


def stored(session: Session, item: Item):
    session.add(item)


@app.get('/items')
def items(session: Session):
    return session.exec(select(Item)).all()


@app.post('/items')
def add(session: Session, body):
    stored(session, body)


def unreached(session: Session):
    session.exec('DELETE FROM audit')
";

#[test]
fn a_search_for_a_table_says_which_routes_reach_it() {
    let root = std::env::temp_dir().join(format!("recon-ai-tables-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("app")).unwrap();
    fs::write(root.join("app/__init__.py"), "").unwrap();
    fs::write(root.join("app/api.py"), API).unwrap();
    let db = root.join("index.db");
    index::index(&root, &db, &IndexOptions { threads: 2, ..Default::default() }).unwrap();

    let mut tools = Tools::new(&db, &root);
    tools.begin(6).unwrap();
    let mut search = |query: &str| tools.call("search", &json!({ "query": query })).0;
    let said = search("routes that write Item");
    assert!(said.contains("table Item is written by stored (app/api.py:12)\n"), "{said}");
    assert!(said.contains("table Item is read by items (app/api.py:17)\n"), "{said}");
    assert!(said.contains("routes and programs that write it: 1\n  POST /items  add (app/api.py:21) \u{2192} stored\n"), "{said}");
    assert!(said.contains("do not write it: 1\n  GET /items  items (app/api.py:16)\n"), "{said}");

    let said = search("audit");
    assert!(said.contains("table audit is written by unreached (app/api.py:26)\nno route or program is known to reach it\n"), "{said}");
    assert_eq!(search("nothing_like_it"), "No symbols match.");
    let _ = fs::remove_dir_all(&root);
}
