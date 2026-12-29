//! Which database tables code reads and writes, end to end: write a small
//! application to a temp folder, index it, and ask.

use std::fs;
use std::path::PathBuf;

use recon_core::index::{self, IndexOptions};
use recon_core::query;
use recon_core::store::Store;

struct Repo {
    root: PathBuf,
    store: Store,
}

fn index_into(root: &PathBuf, db: &str) -> Store {
    let db = root.join(db);
    index::index(root, &db, &IndexOptions { threads: 2, ..Default::default() }).unwrap();
    Store::open(&db).unwrap()
}

fn build(name: &str, files: &[(&str, &str)]) -> Repo {
    let root = std::env::temp_dir().join(format!("recon-tables-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (path, body) in files {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, body).unwrap();
    }
    Repo { store: index_into(&root, "index.db"), root }
}

impl Repo {
    /// What a function does to the database: `reads User; writes Item`.
    fn does(&self, name: &str) -> String {
        let mut stmt = self
            .store
            .conn
            .prepare("SELECT t.name, t.access, t.line FROM tables t JOIN symbols s ON s.id = t.src_sym WHERE s.name = ?1 ORDER BY t.name")
            .unwrap();
        let rows = stmt.query_map([name], |r| Ok(query::Touch { name: r.get(0)?, access: r.get(1)?, line: r.get(2)? })).unwrap();
        query::tables_said(&rows.map(Result::unwrap).collect::<Vec<_>>(), 9)
    }

    fn paths(&self, what: &str) -> String {
        query::flows_text(&self.store, what, 8).unwrap()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const DJANGO_MODELS: &str = "from django.db import models


class EntryManager(models.Manager):
    def live(self):
        return self.filter(live=True)


class Entry(models.Model):
    objects = EntryManager()

    def save(self, *args, **kwargs):
        super().save(*args, **kwargs)

    def next_feed(self):
        return Feed.objects.first()


class Feed(models.Model):
    def close(self):
        self.save()


class Config:
    objects = {}
";

const DJANGO_VIEWS: &str = "from django.contrib.auth.models import User
from django.shortcuts import get_object_or_404
from django.views.generic import DeleteView, ListView

from .models import Config, Entry, Feed


def listed(request):
    return Entry.objects.filter(live=True).order_by('-date')[:10]


def cleared(request):
    Entry.objects.filter(live=False).delete()


def managed(request):
    return Entry.objects.live()


def removed(request, pk):
    feed = get_object_or_404(Feed, pk=pk)
    feed.delete()


def swept(request):
    for feed in Feed.objects.filter(old=True):
        feed.delete()


def made(request):
    entry, new = Entry.objects.get_or_create(title='x')


def own_save(request):
    entry = Entry()
    entry.save()


def unknown(request, pk):
    entry = Entry.objects.get(pk=pk)
    feed = entry.next_feed()
    feed.save()


def people(request):
    return User.objects.filter(is_active=True).count()


def person(request, pk):
    return get_object_or_404(User, pk=pk)


def plain(request):
    return Config.objects.get('x')


def constant(request):
    return Entry.STATES.items()


class Entries(ListView):
    model = Entry


class Remove(DeleteView):
    model = Feed
";

#[test]
fn django_code_says_which_tables_it_reads_and_writes() {
    let repo = build("django", &[("blog/models.py", DJANGO_MODELS), ("blog/views.py", DJANGO_VIEWS)]);
    assert_eq!(repo.does("listed"), "reads Entry");
    // A chain is judged by all of it, not by how it begins.
    assert_eq!(repo.does("cleared"), "writes Entry");
    // What the model's own manager does is not guessed at.
    assert_eq!(repo.does("managed"), "uses Entry");
    assert_eq!(repo.does("removed"), "reads and writes Feed");
    assert_eq!(repo.does("swept"), "reads and writes Feed");
    assert_eq!(repo.does("made"), "reads and writes Entry");
    // `Entry.save` is the repository's own, and that is where the write is.
    assert_eq!(repo.does("own_save"), "");
    assert_eq!(repo.does("save"), "writes Entry");
    assert_eq!(repo.does("close"), "writes Feed");
    // A method of the row could give back anything.
    assert_eq!(repo.does("unknown"), "reads Entry");
    assert_eq!(repo.does("people"), "reads User");
    assert_eq!(repo.does("person"), "reads User");
    assert_eq!(repo.does("plain"), "");
    // A constant kept on the class is not a question for the table.
    assert_eq!(repo.does("constant"), "");
    assert_eq!(repo.does("live"), "");
    assert_eq!(repo.does("Entries"), "reads Entry");
    assert_eq!(repo.does("Remove"), "reads and writes Feed");
}

const SQLMODEL: &str = "from sqlmodel import SQLModel


class User(SQLModel, table=True):
    name: str


class Item(SQLModel, table=True):
    title: str
";

const SQLMODEL_API: &str = "from typing import Annotated

from fastapi import Depends
from sqlmodel import Session, delete, func, select

from app.models import Item, User

CurrentUser = Annotated[User, Depends(object)]


def count(session: Session):
    return session.exec(select(func.count()).select_from(Item)).one()


def create(session: Session, user: CurrentUser, body):
    item = Item.model_validate(body)
    session.add(item)
    session.commit()


def rename(session: Session, me: CurrentUser):
    session.add(me)


def drop(session: Session, id: int):
    user = session.get(User, id)
    session.exec(delete(Item).where(Item.owner == id))
    session.delete(user)


def find(session: Session, name: str):
    user = session.exec(select(User).where(User.name == name)).first()
    seen = set()
    seen.add(user)
    return user
";

#[test]
fn a_session_says_which_tables_through_what_it_is_given() {
    let mut repo = build("sqlmodel", &[("app/__init__.py", ""), ("app/models.py", SQLMODEL), ("app/api.py", SQLMODEL_API)]);
    assert_eq!(repo.does("count"), "reads Item");
    assert_eq!(repo.does("create"), "writes Item");
    assert_eq!(repo.does("rename"), "writes User");
    assert_eq!(repo.does("drop"), "writes Item; reads and writes User");
    // Putting a row in a set is not putting it in the database.
    assert_eq!(repo.does("find"), "reads User");
    let text = repo.paths("drop");
    assert!(text.starts_with("\u{2192} database (sqlmodel): writes Item; reads and writes User\n"), "{text}");

    // The model is defined in another file. When it stops being one, or
    // starts again, the code that names it is worked out again.
    fs::write(repo.root.join("app/models.py"), SQLMODEL.replace("class Item(SQLModel, table=True)", "class Item")).unwrap();
    repo.store = index_into(&repo.root, "index.db");
    assert_eq!(repo.does("drop"), "reads and writes User");
    fs::write(repo.root.join("app/models.py"), SQLMODEL).unwrap();
    repo.store = index_into(&repo.root, "index.db");
    assert_eq!(repo.does("drop"), "writes Item; reads and writes User");
    let fresh = index_into(&repo.root, "fresh.db");
    assert_eq!(query::snapshot(&repo.store).unwrap(), query::snapshot(&fresh).unwrap());
}

const BOOKINGS: &str = r#"import { prisma } from './db';

export async function list() {
  return prisma.booking.findMany({ include: { attendees: true } });
}

export async function move(id: number) {
  await prisma.$transaction(async (tx) => {
    const old = await tx.booking.findUnique({ where: { id } });
    await tx.booking.update({ where: { id }, data: {} });
    await tx.bookingReference.deleteMany({ where: { id } });
  });
}

export async function raw() {
  return prisma.$queryRaw`SELECT b.id FROM "Booking" b JOIN "Team" t ON t.id = b.team WHERE b.id = ${1}`;
}

export function built(db: any) {
  return db.selectFrom('public.Host as h').innerJoin('users', 'a', 'b').execute();
}

export class Repo {
  constructor(private readonly prismaClient: any) {}
  add() {
    return this.prismaClient.eventType.create({ data: {} });
  }
}

export function wrapped(this: any) {
  return this.deps.bookingRepository.deleteMany({});
}

export function other(stripe: any) {
  return stripe.customers.create({});
}
"#;

#[test]
fn prisma_and_kysely_name_their_tables() {
    let repo = build(
        "prisma",
        &[
            ("package.json", r#"{ "name": "web", "dependencies": { "@prisma/client": "6.0.0" } }"#),
            ("src/bookings.ts", BOOKINGS),
            ("src/db.ts", "import { PrismaClient } from '@prisma/client';\nexport const prisma = new PrismaClient();\n"),
        ],
    );
    assert_eq!(repo.does("list"), "reads Booking");
    // A transaction's own client counts as the client.
    assert_eq!(repo.does("move"), "writes BookingReference; reads and writes Booking");
    assert_eq!(repo.does("raw"), "reads Booking, Team");
    assert_eq!(repo.does("built"), "reads Host");
    assert_eq!(repo.does("add"), "writes EventType");
    assert_eq!(repo.does("other"), "");
    // The project's own class in front of the query is not a table.
    assert_eq!(repo.does("wrapped"), "");
    assert!(repo.paths("built").starts_with("\u{2192} database (kysely): reads Host\n"), "{}", repo.paths("built"));
}

const RUST_MAIN: &str = r##"use crate::db::Pool;

fn main() {
    load();
    save();
}

fn load(c: &Pool) {
    c.prepare_cached("SELECT id FROM notes WHERE id = ?1");
}

fn save(c: &Pool) {
    sqlx::query!("INSERT INTO notes(body) VALUES (?1)", 1);
    c.execute(r#"UPDATE "tags" SET n = 1"#, ());
}

fn say() {
    log("SELECT id FROM notes");
}
"##;

const PYTHON_TOOL: &str = "import sqlite3


def report(path):
    db = sqlite3.connect(path)
    db.execute(
        '''SELECT n.id FROM notes n
           LEFT JOIN tags t ON t.note = n.id'''
    )
    db.execute(f'DELETE FROM {path}')
";

#[test]
fn sql_in_the_code_names_its_tables() {
    let repo = build(
        "sql",
        &[
            ("Cargo.toml", "[package]\nname = \"notes\"\n[dependencies]\nsqlx = \"0.8\"\n"),
            ("src/main.rs", RUST_MAIN),
            ("tool.py", PYTHON_TOOL),
        ],
    );
    assert_eq!(repo.does("load"), "reads notes");
    assert_eq!(repo.does("save"), "writes notes, tags");
    // A name filled in at run time is not a table.
    assert_eq!(repo.does("report"), "reads notes, tags");
    assert_eq!(repo.does("say"), "");
    let paths = repo.paths("main");
    assert!(paths.contains("reads notes\n") && paths.contains("writes notes, tags\n"), "{paths}");

    let all = query::tables_text(&repo.store, None, 9).unwrap();
    assert_eq!(all, "notes  touched by 3 functions: 2 read, 1 write\ntags  touched by 2 functions: 1 read, 1 write\n");
    let notes = query::tables_text(&repo.store, Some("notes"), 9).unwrap();
    assert!(notes.contains("written by:\n  save  src/main.rs:13\n"), "{notes}");
    assert!(notes.contains("entry points that come to a write: 1\n  notes  main > save\n"), "{notes}");
    assert!(notes.contains("entry points that come to it at all: 1\n  notes  main > "), "{notes}");
}
