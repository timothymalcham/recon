//! Where a path ends, end to end: write a small application to a temp
//! folder, index it, and check what the paths from a function reach. These
//! are the cases where the call does not go through a library's import
//! itself but through something made from it elsewhere.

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
    let root = std::env::temp_dir().join(format!("recon-endings-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (path, body) in files {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, body).unwrap();
    }
    Repo { store: index_into(&root, "index.db"), root }
}

impl Repo {
    /// The paths from a function, each as `a > b => kind (library)`.
    fn ends(&self, what: &str) -> Vec<String> {
        // A class is not found by name as a place to start; a route to a
        // class-based view starts at one.
        let class = self.store.conn.query_row("SELECT id FROM symbols WHERE name = ?1 AND kind = 8", [what], |r| r.get::<_, i64>(0));
        let start = match class {
            Ok(id) => query::Start::Function(id),
            Err(_) => query::find_start(&self.store, what).unwrap(),
        };
        query::flows(&self.store, start, 20)
            .unwrap()
            .iter()
            .map(|f| {
                let hops: Vec<&str> = f.hops.iter().map(|h| h.name.as_str()).collect();
                let reached: Vec<String> = f.boundaries.iter().map(|(k, lib, _)| format!("{} ({lib})", k.label())).collect();
                format!("{} => {}", hops.join(" > "), reached.join(", "))
            })
            .collect()
    }

    fn calls(&self, src: &str, dst: &str) -> bool {
        self.store
            .conn
            .query_row(
                "SELECT 1 FROM edges e JOIN symbols s ON s.id = e.src_sym JOIN symbols d ON d.id = e.dst_sym
                 WHERE s.name = ?1 AND d.name = ?2 AND e.prov < 4",
                [src, dst],
                |_| Ok(()),
            )
            .is_ok()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const DJANGO_MODELS: &str = "from django.db import models


class Base(models.Model):
    class Meta:
        abstract = True


class Entry(Base):
    title = models.CharField(max_length=80)

    def slug(self):
        return self.title.lower()
";

#[test]
fn a_django_model_is_a_door_to_the_database() {
    let repo = build(
        "django",
        &[
            ("blog/__init__.py", ""),
            ("blog/models.py", DJANGO_MODELS),
            (
                "blog/views.py",
                "from django.shortcuts import render
from django.http.response import JsonResponse

from .models import Entry


def index(request):
    entries = Entry.objects.filter(title='x')
    return render(request, 'index.html', {'entries': entries})


def add(request):
    entry = Entry(title=request.POST['title'])
    entry.save()
    return JsonResponse({'ok': True})


def title(request):
    entry = Entry(title='x')
    return JsonResponse({'slug': entry.slug()})
",
            ),
        ],
    );
    // Through the manager, and by asking an instance to save itself.
    assert_eq!(repo.ends("index"), ["index => database (django.db), response (django.shortcuts.render)"]);
    assert_eq!(repo.ends("add"), ["add => database (django.db), response (django.http.JsonResponse)"]);
    // A method the model defines is the repository's own code, not a query.
    assert_eq!(repo.ends("title"), ["title => response (django.http.JsonResponse)"]);
    assert!(repo.calls("title", "slug"));
}

#[test]
fn a_view_that_names_its_model_reads_it() {
    let repo = build(
        "declared",
        &[
            ("blog/__init__.py", ""),
            ("blog/models.py", DJANGO_MODELS),
            (
                "blog/views.py",
                "from django.views import generic

from . import models


class EntryMixin:
    model = models.Entry


class EntryList(EntryMixin, generic.ListView):
    paginate_by = 10


class About(generic.TemplateView):
    template_name = 'about.html'
",
            ),
        ],
    );
    assert_eq!(
        repo.ends("EntryList"),
        ["EntryList > EntryMixin => database (django.db)", "EntryList => response (django.views.generic)"]
    );
    assert_eq!(repo.ends("About"), ["About => response (django.views.generic)"]);
}

#[test]
fn a_typed_parameter_is_what_its_type_says() {
    let repo = build(
        "typed",
        &[
            ("app/__init__.py", ""),
            (
                "app/deps.py",
                "from typing import Annotated

from fastapi import Depends
from sqlmodel import Session


def get_db():
    yield None


SessionDep = Annotated[Session, Depends(get_db)]
",
            ),
            (
                "app/models.py",
                "from sqlmodel import SQLModel


class Item(SQLModel, table=True):
    title: str


class ItemPublic(SQLModel):
    title: str
",
            ),
            (
                "app/service.py",
                "class Mailer:
    def send(self, to):
        return to
",
            ),
            (
                "app/routes.py",
                "from sqlmodel import Session

from app.deps import SessionDep
from app.models import Item, ItemPublic
from app.service import Mailer


def create_item(session: SessionDep, item_in: ItemPublic):
    item = Item.model_validate(item_in)
    session.add(item)
    session.commit()
    return item


def remove_item(db: Session | None, item):
    db.delete(item)


def show_item(item_in: ItemPublic):
    item = Item.model_validate(item_in)
    return ItemPublic.model_validate(item)


def notify(mailer: Mailer, to: str):
    return mailer.send(to.strip())
",
            ),
        ],
    );
    // The alias is followed to the library class it names.
    assert_eq!(repo.ends("create_item"), ["create_item => database (sqlmodel)"]);
    assert_eq!(repo.ends("remove_item"), ["remove_item => database (sqlmodel)"]);
    // A model class is also plain data: validating one is not a query.
    assert!(repo.ends("show_item").is_empty(), "{:?}", repo.ends("show_item"));
    // A parameter typed as a class of the repository resolves to its method.
    assert!(repo.calls("notify", "send"));
}

#[test]
fn a_shared_object_carries_its_library_with_it() {
    let repo = build(
        "shared-py",
        &[
            ("app/__init__.py", ""),
            (
                "app/db.py",
                "from flask_sqlalchemy import SQLAlchemy
from sqlalchemy import create_engine

db = SQLAlchemy()
engine = create_engine('sqlite://')


class Cache:
    def warm(self):
        return 1


cache = Cache()
settings = dict(debug=True)
",
            ),
            (
                "app/models.py",
                "from app.db import db


class User(db.Model):
    name = db.Column(db.String)
",
            ),
            (
                "app/views.py",
                "from app.db import cache, db, engine, settings
from app.models import User


def users():
    return User.query.all()


def add_user(name):
    db.session.add(User(name=name))
    db.session.commit()


def raw():
    with engine.connect() as conn:
        return conn


def warm():
    return cache.warm()


def debug():
    return settings.get('debug')
",
            ),
        ],
    );
    assert_eq!(repo.ends("users"), ["users => database (flask_sqlalchemy)"]);
    assert_eq!(repo.ends("add_user"), ["add_user => database (flask_sqlalchemy)"]);
    assert_eq!(repo.ends("raw"), ["raw => database (sqlalchemy)"]);
    // A shared instance of the repository's own class resolves to its method.
    assert!(repo.calls("warm", "warm"));
    // A plain value made by a built-in is nothing.
    assert!(repo.ends("debug").is_empty());
}

#[test]
fn a_prisma_client_is_known_wherever_it_is_kept() {
    let repo = build(
        "prisma",
        &[
            ("package.json", r#"{"name": "shop", "dependencies": {"@prisma/client": "^6.0.0"}}"#),
            (
                "src/db.ts",
                "import { PrismaClient } from '@prisma/client';
import _ from 'lodash';

export const prisma = new PrismaClient();
export const group = (rows: number[]) => _.groupBy(rows, (r) => r % 2);
",
            ),
            (
                "src/generated.ts",
                "import { PrismaClient } from './generated/prisma/client';

export const client: PrismaClient = make() as unknown as PrismaClient;
",
            ),
            (
                "src/users.ts",
                "import { prisma } from './db';
import { client } from './generated';

export async function listUsers() {
  return prisma.user.findMany();
}

export async function addUser(name: string) {
  return client.user.create({ data: { name } });
}

export class OrderStore {
  constructor(private readonly dbWrite: { prisma: any }) {}

  async paid() {
    return this.dbWrite.prisma.order.count({ where: { paid: true } });
  }

  async move(tx: any) {
    return tx.order.updateMany({ data: { moved: true } });
  }
}

export class Carts {
  findMany() {
    return [];
  }
}

export class Checkout {
  constructor(private readonly carts: Carts, private session: { user: any }) {}

  open() {
    return this.carts.findMany();
  }

  who() {
    return this.session.user.update();
  }
}
",
            ),
        ],
    );
    // Made from the library in another file, and reached through the import.
    assert_eq!(repo.ends("listUsers"), ["listUsers => database (@prisma/client)"]);
    // The client's type comes from generated code that a checkout lacks.
    assert_eq!(repo.ends("addUser"), ["addUser => database (@prisma/client)"]);
    // Kept in a field of something else: known by its name and the query's shape.
    assert_eq!(repo.ends("OrderStore::paid"), ["OrderStore::paid => database (prisma)"]);
    // A transaction handle has no name to go by, but `updateMany` is Prisma's own word.
    assert_eq!(repo.ends("OrderStore::move"), ["OrderStore::move => database (prisma)"]);
    // A method of the repository with a query's name is the repository's.
    assert!(repo.calls("open", "findMany"));
    assert!(repo.ends("Checkout::open").is_empty(), "{:?}", repo.ends("Checkout::open"));
    // `update` is everyone's word: without the client's name it says nothing.
    assert!(repo.ends("Checkout::who").is_empty());
    // A call into a library that is not a boundary stays nothing.
    assert!(repo.ends("group").is_empty());
}

#[test]
fn prisma_words_mean_nothing_without_prisma() {
    let repo = build(
        "no-prisma",
        &[
            ("package.json", r#"{"name": "shop", "dependencies": {"express": "^5.0.0"}}"#),
            (
                "src/users.ts",
                "export async function listUsers(store: any) {
  return store.user.findMany();
}
",
            ),
        ],
    );
    assert!(repo.ends("listUsers").is_empty());
}

#[test]
fn a_node_handler_sends_the_reply() {
    let repo = build(
        "reply",
        &[
            ("package.json", r#"{"name": "api", "dependencies": {"express": "^5.0.0"}}"#),
            (
                "src/users.js",
                "const db = require('./db');

exports.list = function (req, res) {
  res.json(db.all());
};

exports.show = async (req, res) => {
  const found = db.all()[0];
  if (!found) return res.status(404).send('none');
  res.render('user', { found });
};

exports.proxy = async function (url) {
  const body = await fetch(url).then((res) => res.json());
  return body;
};

exports.count = function (request) {
  const res = [1, 2, 3];
  return res.end;
};
",
            ),
            (
                "src/db.js",
                "const fs = require('fs');

exports.all = function () {
  return JSON.parse(fs.readFileSync('users.json'));
};
",
            ),
        ],
    );
    // The reply does not end the path: what the handler read is further on,
    // and comes first.
    assert_eq!(repo.ends("list"), ["list > all => filesystem (fs)", "list => response (http)"]);
    assert_eq!(repo.ends("show"), ["show > all => filesystem (fs)", "show => response (http)"]);
    // `res` here is what `fetch` returned, not a reply.
    assert_eq!(repo.ends("proxy"), ["proxy => network (global:fetch)"]);
    assert!(repo.ends("count").is_empty());
}

#[test]
fn a_class_calls_what_its_constructor_was_given() {
    let repo = build(
        "nest",
        &[
            ("package.json", r#"{"name": "api", "dependencies": {"@nestjs/common": "^10.0.0", "@prisma/client": "^6.0.0"}}"#),
            (
                "src/hooks.repository.ts",
                "export class PrismaService {
  prisma: any;
}

export class HooksRepository {
  constructor(private readonly db: PrismaService) {}

  async byUrl(url: string) {
    return this.db.prisma.webhook.findFirst({ where: { url } });
  }
}
",
            ),
            (
                "src/hooks.service.ts",
                "import { HooksRepository } from './hooks.repository';

export class BaseService {
  constructor(protected readonly hooks: HooksRepository) {}
}

export class HooksService extends BaseService {
  private readonly cache: Map<string, string>;

  async create(url: string) {
    this.cache.get(url);
    return this.hooks.byUrl(url);
  }
}
",
            ),
            (
                "src/hooks.controller.ts",
                "import { Controller, Post } from '@nestjs/common';
import { HooksService } from './hooks.service';

@Controller('hooks')
export class HooksController {
  constructor(private readonly service: HooksService) {}

  @Post('/')
  async createHook(body: { url: string }) {
    return this.service.create(body.url);
  }
}
",
            ),
        ],
    );
    assert!(repo.calls("createHook", "create"));
    // The field is declared by the class this one extends.
    assert!(repo.calls("create", "byUrl"));
    assert_eq!(
        repo.ends("POST /hooks"),
        ["HooksController::createHook > HooksService::create > HooksRepository::byUrl => database (prisma)"]
    );
}

#[test]
fn an_ending_follows_a_change_in_another_file() {
    let repo = build(
        "follows",
        &[
            ("app/__init__.py", ""),
            ("app/db.py", "from sqlalchemy import create_engine\n\nengine = create_engine('sqlite://')\n"),
            ("app/views.py", "from app.db import engine\n\n\ndef raw():\n    return engine.connect()\n"),
        ],
    );
    assert_eq!(repo.ends("raw"), ["raw => database (sqlalchemy)"]);

    // The name now holds something of the repository's own. Only db.py changed.
    fs::write(
        repo.root.join("app/db.py"),
        "class Engine:\n    def connect(self):\n        return 1\n\n\nengine = Engine()\n",
    )
    .unwrap();
    let store = index_into(&repo.root, "index.db");
    let start = query::find_start(&store, "raw").unwrap();
    assert!(query::flows(&store, start, 20).unwrap().is_empty());

    // And the index kept up to date agrees with one built from nothing.
    let fresh = index_into(&repo.root, "fresh.db");
    assert_eq!(query::snapshot(&store).unwrap(), query::snapshot(&fresh).unwrap());
}
