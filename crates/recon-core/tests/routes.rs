//! Routes, end to end: write a small web application to a temp folder, index
//! it, and check the URLs listed and the function each one starts in.

use std::fs;
use std::path::PathBuf;

use recon_core::index::{self, IndexOptions};
use recon_core::project::EntryKind;
use recon_core::query;
use recon_core::store::Store;

struct Repo {
    root: PathBuf,
    store: Store,
}

fn build(name: &str, files: &[(&str, &str)]) -> Repo {
    let root = std::env::temp_dir().join(format!("recon-routes-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (path, body) in files {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, body).unwrap();
    }
    let db = root.join("index.db");
    index::index(&root, &db, &IndexOptions { threads: 2, ..Default::default() }).unwrap();
    Repo { store: Store::open(&db).unwrap(), root }
}

impl Repo {
    fn reindex(&self) {
        index::index(&self.root, &self.root.join("index.db"), &IndexOptions { threads: 2, ..Default::default() }).unwrap();
    }

    /// Routes as `name -> handler`: the handler is the function's name, or
    /// the file in brackets when only the file is known.
    fn routes(&self) -> Vec<String> {
        let mut out: Vec<String> = query::entries(&self.store)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == EntryKind::Route)
            .map(|e| {
                let handler = match e.sym {
                    Some(id) => self.store.conn.query_row("SELECT name FROM symbols WHERE id = ?1", [id], |r| r.get::<_, String>(0)).unwrap(),
                    None => format!("({})", e.path),
                };
                format!("{} -> {handler}", e.name)
            })
            .collect();
        out.sort();
        out
    }

    fn calls(&self, src: &str, dst: &str) -> bool {
        self.store
            .conn
            .query_row(
                "SELECT 1 FROM edges e JOIN symbols s ON s.id = e.src_sym JOIN symbols d ON d.id = e.dst_sym
                 WHERE s.name = ?1 AND d.name = ?2",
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

#[test]
fn django_routes_are_joined_through_includes() {
    let repo = build(
        "django",
        &[
            (
                "site/urls.py",
                r#"from django.contrib import admin
from django.urls import include, path
from blog import views as blog_views

urlpatterns = [
    path("", blog_views.home, name="home"),
    path("blog/", include("blog.urls")),
    path("admin/", admin.site.urls),
]
"#,
            ),
            (
                "blog/urls.py",
                r#"from django.contrib.auth.decorators import login_required
from django.urls import path, re_path
from . import views
from .views import PostDetail

urlpatterns = [
    path("", views.index),
    path("<int:pk>/", PostDetail.as_view(), name="detail"),
    path("new/", login_required(views.create)),
    re_path(r"^archive/(?P<year>[0-9]{4})/$", views.archive),
]
"#,
            ),
            (
                "blog/views.py",
                r#"def home(request):
    return None

def index(request):
    return None

def create(request):
    return None

def archive(request, year):
    return None

class PostDetail:
    def get(self, request, pk):
        return None
"#,
            ),
            ("blog/__init__.py", ""),
            // A test's own URL file says nothing about what the program answers.
            (
                "blog/tests/urls.py",
                r#"from django.urls import path
from blog import views

urlpatterns = [path("only-in-tests/", views.index)]
"#,
            ),
        ],
    );
    assert_eq!(
        repo.routes(),
        [
            "/ -> home",
            "/admin/ -> (site/urls.py)",
            "/blog/ -> index",
            "/blog/<int:pk>/ -> PostDetail",
            "/blog/archive/(?P<year>[0-9]{4})/ -> archive",
            "/blog/new/ -> create",
        ]
    );
}

#[test]
fn fastapi_and_flask_routes_take_their_router_prefixes() {
    let repo = build(
        "py",
        &[
            (
                "app/main.py",
                r#"from fastapi import FastAPI
from .routers import users

app = FastAPI()
app.include_router(users.router, prefix="/api")

@app.get("/health")
def health():
    return {}
"#,
            ),
            (
                "app/routers/users.py",
                r#"from fastapi import APIRouter

router = APIRouter(prefix="/users")

@router.get("/{user_id}")
async def read_user(user_id: int):
    return {}

@router.post("")
def create_user():
    return {}
"#,
            ),
            (
                "web/site.py",
                r#"from unittest import mock
from flask import Blueprint, Flask

app = Flask(__name__)
bp = Blueprint("admin", __name__, url_prefix="/admin")

@app.route("/")
def index():
    return ""

@bp.route("/users", methods=["GET", "POST"])
def users():
    return ""

@mock.patch("web.site.index")
def not_a_route(m):
    return m

def report():
    return ""

app.add_url_rule("/report", view_func=report)
app.register_blueprint(bp)
"#,
            ),
        ],
    );
    assert_eq!(
        repo.routes(),
        [
            "GET / -> index",
            "GET /api/users/{user_id} -> read_user",
            "GET /health -> health",
            "GET /report -> report",
            "GET,POST /admin/users -> users",
            "POST /api/users -> create_user",
        ]
    );
}

#[test]
fn express_routes_follow_mounts_to_their_handlers() {
    let repo = build(
        "express",
        &[
            (
                "src/server.ts",
                r#"import express from 'express';
import axios from 'axios';
import users from './routes/users';
import { login } from './auth';

const app = express();
app.use(express.json());
app.use('/api/users', users);
app.post('/login', limit(5), login);
app.get('/health', (req, res) => {
  res.send(check());
});

function check() {
  return axios.get('/upstream');
}
function limit(n: number) {
  return n;
}
"#,
            ),
            (
                "src/routes/users.ts",
                r#"import { Router } from 'express';
import * as controller from '../controllers/users';

const router = Router();
router.get('/', controller.list);
router.route('/:id').get(controller.show).delete(async (req, res) => {
  await controller.remove(req.params.id);
});

export default router;
"#,
            ),
            (
                "src/controllers/users.ts",
                r#"export function list(req, res) {}
export function show(req, res) {}
export async function remove(id: string) {}
"#,
            ),
            ("src/auth.ts", "export function login(req, res) {}\n"),
        ],
    );
    assert_eq!(
        repo.routes(),
        [
            "DELETE /api/users/:id -> DELETE /:id",
            "GET /api/users/ -> list",
            "GET /api/users/:id -> show",
            "GET /health -> GET /health",
            "POST /login -> login",
        ]
    );
    // A handler written in place is a function of its own: what it calls is its.
    assert!(repo.calls("GET /health", "check"));
    assert!(repo.calls("DELETE /:id", "remove"));
}

#[test]
fn a_request_made_is_not_a_route_answered() {
    let repo = build(
        "client",
        &[(
            "src/client.ts",
            r#"import axios from 'axios';

const cache = new Map<string, string>();

export async function load(api) {
  cache.get('/users');
  await axios.get('/users', { timeout: 5 });
  return api.get('/users', (rows) => rows);
}
"#,
        )],
    );
    assert_eq!(repo.routes(), Vec::<String>::new());
}

#[test]
fn a_next_app_has_the_routes_its_files_spell() {
    let page = "export default function Page() {\n  return null;\n}\n";
    let repo = build(
        "next",
        &[
            ("web/package.json", r#"{ "name": "web", "dependencies": { "next": "15.0.0" } }"#),
            ("web/app/page.tsx", page),
            ("web/app/layout.tsx", "export default function Layout({ children }) {\n  return children;\n}\n"),
            ("web/app/(shop)/cart/page.tsx", "function Cart() {\n  return null;\n}\nexport default Cart;\n"),
            ("web/app/blog/[slug]/page.tsx", page),
            (
                "web/app/api/users/[id]/route.ts",
                r#"export async function GET(request: Request) {
  return new Response();
}
export async function DELETE(request: Request) {
  return new Response();
}
"#,
            ),
            ("web/pages/api/hello.ts", "export default function handler(req, res) {\n  res.end();\n}\n"),
            ("web/pages/_app.tsx", "export default function App() {\n  return null;\n}\n"),
            // Not a Next.js app: a folder named `app` here means nothing.
            ("tools/package.json", r#"{ "name": "tools" }"#),
            ("tools/app/page.tsx", page),
        ],
    );
    assert_eq!(
        repo.routes(),
        [
            "/ -> Page",
            "/blog/[slug] -> Page",
            "/cart -> Cart",
            "ANY /api/hello -> handler",
            "DELETE /api/users/[id] -> DELETE",
            "GET /api/users/[id] -> GET",
        ]
    );
}

#[test]
fn nest_controllers_give_their_methods_routes() {
    let repo = build(
        "nest",
        &[(
            "src/bookings.controller.ts",
            r#"import { Controller, Get, Post, Param, UseGuards } from "@nestjs/common";
import { PREFIX } from "./constants";

@Controller({ path: "/v2/bookings", version: "2" })
@UseGuards(Auth)
export class BookingsController {
  constructor(private readonly bookings: BookingsService) {}

  // One booking.
  @Get("/:uid")
  @UseGuards(Owner)
  async getBooking(@Param("uid") uid: string) {
    return this.bookings.get(uid);
  }

  @Post()
  create() {}

  helper() {}
}

@Controller("users")
class UsersController {
  @Get()
  list() {}

  @Get(["me", "self"])
  me() {}
}

// The prefix is not written here, so nothing is claimed about these.
@Controller(PREFIX)
class Elsewhere {
  @Get("x")
  x() {}
}

// A decorator of the same name on a class that is no controller.
class Model {
  @Get()
  value() {}
}
"#,
        )],
    );
    assert_eq!(
        repo.routes(),
        ["GET /users -> list", "GET /users/me -> me", "GET /v2/bookings/:uid -> getBooking", "POST /v2/bookings -> create"]
    );
}

#[test]
fn a_handler_is_followed_through_self_and_reexports() {
    let repo = build(
        "handlers",
        &[
            (
                "shop/admin.py",
                r#"from django.urls import path
from shop.views import Detail, checkout

class Site:
    def get_urls(self):
        return [
            path("", self.index, name="index"),
            path("<int:pk>/", Detail.as_view()),
            path("checkout/", checkout),
        ]

    def index(self, request):
        return None
"#,
            ),
            ("shop/views/__init__.py", "from .detail import Detail\nfrom .cart import *\n"),
            ("shop/views/detail.py", "class Detail:\n    pass\n"),
            ("shop/views/cart.py", "def checkout(request):\n    return None\n"),
        ],
    );
    assert_eq!(repo.routes(), ["/ -> index", "/<int:pk>/ -> Detail", "/checkout/ -> checkout"]);
}

#[test]
fn a_prefix_that_is_not_written_out_is_named_not_guessed() {
    let repo = build(
        "prefix",
        &[
            (
                "app/main.py",
                r#"from fastapi import FastAPI
from app.api import api_router
from app.config import settings

app = FastAPI()
app.include_router(api_router, prefix=settings.API_V1_STR)
"#,
            ),
            (
                "app/api.py",
                r#"from fastapi import APIRouter

api_router = APIRouter()

@api_router.get("/items/")
def read_items():
    return []
"#,
            ),
            ("app/config.py", "settings = object()\n"),
        ],
    );
    assert_eq!(repo.routes(), ["GET /{settings.API_V1_STR}/items/ -> read_items"]);
}

#[test]
fn commonjs_handlers_and_passed_on_exports_are_found() {
    let repo = build(
        "cjs",
        &[
            (
                "index.js",
                r#"var express = require('express');
var user = require('./user');

var app = express();
app.get('/users', user.list);
app.all('/user/:id/:op?', user.load);
"#,
            ),
            (
                "user.js",
                r#"exports.list = function (req, res) {
  res.render('users');
};

exports.load = function (req, res, next) {
  next();
};
"#,
            ),
            ("web/package.json", r#"{ "name": "web", "dependencies": { "next": "15.0.0" } }"#),
            ("web/lib/handler.ts", "export async function handler(req: Request) {\n  return new Response();\n}\n"),
            ("web/app/api/og/route.ts", "import { handler } from '../../../lib/handler';\n\nexport { handler as GET };\n"),
            ("web/pages/embed.tsx", "export { default } from './index';\n"),
            ("web/pages/index.tsx", "import Home from '../views/home';\n\nexport default Home;\n"),
            ("web/views/home.tsx", "export default function Home() {\n  return null;\n}\n"),
        ],
    );
    assert_eq!(
        repo.routes(),
        ["/ -> Home", "/embed -> Home", "ANY /user/:id/:op? -> load", "GET /api/og -> handler", "GET /users -> list"]
    );
}

#[test]
fn a_path_from_a_class_based_view_goes_through_its_methods_and_bases() {
    let repo = build(
        "class-view",
        &[
            (
                "shop/urls.py",
                r#"from django.urls import path
from shop.views import Plain, Report

urlpatterns = [
    path("report/", Report.as_view()),
    path("plain/", Plain.as_view()),
]
"#,
            ),
            (
                "shop/views.py",
                r#"import subprocess

class Base:
    def render(self):
        return subprocess.run(["ls"])

class Report(Base):
    def get(self, request):
        return self.render()

class Plain(Base):
    pass
"#,
            ),
        ],
    );
    let path_from = |route: &str| -> Vec<String> {
        let entry = query::entries(&repo.store).unwrap().into_iter().find(|e| e.name == route).unwrap();
        let flows = query::flows(&repo.store, query::Start::Function(entry.sym.unwrap()), 4).unwrap();
        flows.first().map(|f| f.hops.iter().map(|h| h.name.clone()).collect()).unwrap_or_default()
    };
    assert_eq!(path_from("/report/"), ["Report", "Report::get", "Base::render"]);
    assert_eq!(path_from("/plain/"), ["Plain", "Base", "Base::render"]);
}

#[test]
fn a_path_goes_on_through_what_a_page_renders() {
    let repo = build(
        "rendered",
        &[
            ("web/package.json", r#"{ "name": "web", "dependencies": { "next": "15.0.0" } }"#),
            (
                "web/app/orders/page.tsx",
                r#"import { OrderList } from "../../parts/OrderList";

export default function Page() {
  return (
    <main>
      <OrderList />
    </main>
  );
}
"#,
            ),
            (
                "web/parts/OrderList.tsx",
                r#"import { loadOrders } from "./orders";

export function OrderList() {
  const orders = loadOrders();
  return <ul>{orders}</ul>;
}
"#,
            ),
            ("web/parts/orders.ts", "export function loadOrders() {\n  return fetch(\"https://orders.example.com\");\n}\n"),
            // A file of tests beside the code is test code, and no path enters it.
            ("web/parts/tests.ts", "import { loadOrders } from \"./orders\";\n\nexport function check() {\n  return loadOrders();\n}\n"),
        ],
    );
    let entry = query::entries(&repo.store).unwrap().into_iter().find(|e| e.name == "/orders").unwrap();
    let flows = query::flows(&repo.store, query::Start::Function(entry.sym.unwrap()), 4).unwrap();
    let flow = flows.first().expect("the page reaches the network through what it renders");
    assert_eq!(flow.hops.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["Page", "OrderList", "loadOrders"]);
    assert_eq!(flow.hops.iter().map(|h| (h.rendered, h.via_line)).collect::<Vec<_>>(), [(false, 0), (true, 6), (false, 4)]);
    assert_eq!(flow.name_matched, 0);
    let text = query::flows_text(&repo.store, "/orders", 4).unwrap();
    assert!(text.contains("OrderList  web/parts/OrderList.tsx:3  (rendered)"), "{text}");
    // The call tree below the page has the component in it too.
    let tree = query::trace(&repo.store, "Page", 3, 2000).unwrap();
    assert!(tree.contains("OrderList") && tree.contains("loadOrders"), "{tree}");
    let tests: i64 = repo.store.conn.query_row("SELECT COUNT(*) FROM files WHERE flags & 2 != 0 AND path = 'web/parts/tests.ts'", [], |r| r.get(0)).unwrap();
    assert_eq!(tests, 1);
}

#[test]
fn a_path_goes_through_a_name_that_holds_a_component() {
    let repo = build(
        "held",
        &[
            ("web/package.json", r#"{ "name": "web", "dependencies": { "next": "15.0.0" } }"#),
            (
                "web/app/orders/page.tsx",
                r#"import dynamic from "next/dynamic";
import { Memo } from "../../parts/Memo";
import { Row } from "../../parts/Row";

const Lazy = dynamic(() => import("../../parts/Chart"));
const Named = dynamic(() => import("../../parts/charts").then((m) => m.Pie), { ssr: false });

export default function Page() {
  return (
    <main>
      <Lazy />
      <Named />
      <Row />
      <Memo />
    </main>
  );
}
"#,
            ),
            (
                "web/app/plain/page.tsx",
                "import { settings } from \"../../parts/settings\";\n\nexport default function Page() {\n  return <p>{settings.read()}</p>;\n}\n",
            ),
            ("web/parts/Chart.tsx", "export default function Chart() {\n  fetch(\"https://chart.example.com\");\n  return null;\n}\n"),
            (
                "web/parts/charts.tsx",
                "export function Bar() {\n  return null;\n}\n\nexport function Pie() {\n  fetch(\"https://pie.example.com\");\n  return null;\n}\n",
            ),
            (
                "web/parts/Row.tsx",
                r#"import { forwardRef } from "react";

export const Row = forwardRef<HTMLDivElement, {}>((props, ref) => {
  fetch("https://row.example.com");
  return <div ref={ref} />;
});
"#,
            ),
            // What is wrapped is imported, so the name stays a variable.
            ("web/parts/Memo.tsx", "import { memo } from \"react\";\nimport { Table } from \"./Table\";\n\nexport const Memo = memo(Table);\n"),
            ("web/parts/Table.tsx", "export function Table() {\n  fetch(\"https://table.example.com\");\n  return null;\n}\n"),
            // What is wrapped is written above, under a cast: the name is a function.
            (
                "web/parts/Cast.tsx",
                "import { forwardRef } from \"react\";\n\nfunction Inner() {\n  return null;\n}\n\nexport const Cast = forwardRef(Inner) as typeof Inner;\n",
            ),
            ("web/parts/make.ts", "export function make(load: () => unknown) {\n  return { read: () => load() };\n}\n"),
            (
                "web/parts/settings.ts",
                "import { make } from \"./make\";\n\nexport const settings = make(() => fetch(\"https://settings.example.com\"));\n",
            ),
        ],
    );
    let paths = |route: &str| -> Vec<String> {
        let entry = query::entries(&repo.store).unwrap().into_iter().find(|e| e.name == route).unwrap();
        let mut found: Vec<String> = query::flows(&repo.store, query::Start::Function(entry.sym.unwrap()), 8)
            .unwrap()
            .iter()
            .map(|f| f.hops.iter().map(|h| h.name.as_str()).collect::<Vec<_>>().join(" > "))
            .collect();
        found.sort();
        found
    };
    assert_eq!(paths("/orders"), ["Page > Lazy > Chart", "Page > Memo > Table", "Page > Named > Pie", "Page > Row"]);
    // Calling a member of a value is not calling the value: what `settings`
    // was set up with is not known to run when `read` does.
    assert!(paths("/plain").is_empty(), "{:?}", paths("/plain"));
    let kind = |name: &str| repo.store.conn.query_row("SELECT kind FROM symbols WHERE name = ?1", [name], |r| r.get::<_, u8>(0)).unwrap();
    assert_eq!((kind("Cast"), kind("Memo"), kind("Lazy")), (2, 12, 12));
    assert!(repo.calls("Cast", "Inner") && repo.calls("Memo", "Table") && repo.calls("Named", "Pie") && !repo.calls("Named", "Bar"));
    // Back from the component to the route that renders the name that holds it.
    let table: i64 = repo.store.conn.query_row("SELECT id FROM symbols WHERE name = 'Table'", [], |r| r.get(0)).unwrap();
    let ways = query::ways_to(&repo.store, &[table]).unwrap();
    assert_eq!(ways.iter().map(|w| format!("{}: {}", w.entry.name, w.hops.iter().map(|h| h.name.as_str()).collect::<Vec<_>>().join(" > "))).collect::<Vec<_>>(), ["/orders: Page > Memo > Table"]);
}

#[test]
fn routes_follow_an_edit() {
    let api = |path: &str| format!("from fastapi import FastAPI\n\napp = FastAPI()\n\n@app.get(\"{path}\")\ndef a():\n    return 1\n");
    let repo = build("edit", &[("api.py", &api("/a"))]);
    assert_eq!(repo.routes(), ["GET /a -> a"]);
    // Only the path changes: no symbol appears or goes, and the list still follows.
    fs::write(repo.root.join("api.py"), api("/b")).unwrap();
    repo.reindex();
    assert_eq!(repo.routes(), ["GET /b -> a"]);
    fs::write(repo.root.join("api.py"), "def a():\n    return 1\n").unwrap();
    repo.reindex();
    assert_eq!(repo.routes(), Vec::<String>::new());
}

#[test]
fn a_handler_follows_a_change_in_what_passes_it_on() {
    let repo = build(
        "passed-on",
        &[
            ("shop/urls.py", "from django.urls import path\nfrom shop.views import detail\n\nurlpatterns = [path(\"item/\", detail)]\n"),
            ("shop/views/__init__.py", "from .old import detail\n"),
            ("shop/views/old.py", "def detail(request):\n    return None\n"),
            ("shop/views/new.py", "def other():\n    return None\n\ndef detail(request):\n    return None\n"),
        ],
    );
    let place = |repo: &Repo| -> String {
        let e = query::entries(&repo.store).unwrap().into_iter().find(|e| e.kind == EntryKind::Route).unwrap();
        format!("{}:{}", e.path, e.line)
    };
    assert_eq!(place(&repo), "shop/views/old.py:1");
    // Only an import changes, in a file that declares no route itself.
    fs::write(repo.root.join("shop/views/__init__.py"), "from .new import detail\n").unwrap();
    repo.reindex();
    assert_eq!(place(&repo), "shop/views/new.py:4");
}
