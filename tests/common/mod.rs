//! A cluster of application instances in one process, sharing one database the way separate
//! servers do: each `Application` has its own connection pool, container and clock, and the
//! database is the only thing they share. Every test gets a database of its own, migrated and
//! committed for real, so concurrent transactions meet as they do in production.
//!
//! The database is SQLite in a file, or the server `TEST_DATABASE_URL` names, as CI's PostgreSQL
//! and MySQL jobs do: each test creates its own database there.

#![allow(dead_code, reason = "each test file uses some of these")]

use std::sync::atomic::{AtomicU64, Ordering};

use laravel::config::filesystems::LocalDisk;
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel_invoices::prelude::*;

laravel::db::migrations!(fn migrations = "tests/migrations");

/// The key every instance signs links with, as servers of one application share theirs.
pub const APP_KEY: &str = "base64:YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY=";

#[model]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl HasInvoices for User {}

/// `amount` in euros.
pub fn eur(amount: &str) -> Money {
    Money::of(amount, "EUR").unwrap()
}

/// Several instances of one application on one database.
pub struct Cluster {
    pub apps: Vec<Application>,
    pub url: String,
    /// The directory of the `invoices` disk every instance shares, as servers share a bucket.
    pub files: std::path::PathBuf,
    database: Database,
}

/// Where a test's database lives, to delete it afterwards.
enum Database {
    File(String),
    /// The server's URL and the database's name.
    Server(String, String),
}

impl Cluster {
    /// The first instance, for work that any instance could do.
    pub fn app(&self) -> &Application {
        &self.apps[0]
    }

    /// Run `work` on instance `i`, as a request to that server would.
    pub async fn on<T>(&self, i: usize, work: impl AsyncFnOnce() -> T) -> T {
        self.apps[i % self.apps.len()].scope(work).await
    }

    /// Move every instance's clock to `time`, where it stands still.
    pub fn travel_to(&self, time: &str) {
        let at: Timestamp = time
            .parse()
            .expect("a timestamp such as 2026-12-11T09:00:00Z");
        for app in &self.apps {
            app.travel_to(at);
        }
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.files);
        match &self.database {
            Database::File(file) => {
                for suffix in ["", "-wal", "-shm"] {
                    let _ = std::fs::remove_file(format!("{file}{suffix}"));
                }
            }
            // A runtime of its own, as `Drop` can't await, connected to the server's own
            // database, as a database can't be dropped from inside it...
            Database::Server(server, name) => {
                let (server, name) = (server.clone(), name.clone());
                let dropped = std::thread::spawn(move || {
                    let (maintenance, sql) = if server.starts_with("postgres") {
                        (
                            "postgres",
                            format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"),
                        )
                    } else {
                        ("mysql", format!("DROP DATABASE IF EXISTS `{name}`"))
                    };
                    let app = Application::configure()
                        .for_testing(env!("CARGO_MANIFEST_DIR"))
                        .with_env("DATABASE_URL", format!("{server}/{maintenance}"))
                        .create();
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("a runtime to drop the database");
                    runtime.block_on(app.scope(async || {
                        db::default_connection()?
                            .query(db::AssertSqlSafe(sql))
                            .statement()
                            .await
                    }))
                });
                if let Ok(Err(error)) = dropped.join() {
                    eprintln!("couldn't drop the test database: {error}");
                }
            }
        }
    }
}

static DATABASES: AtomicU64 = AtomicU64::new(0);

/// A new database's URL, a file for SQLite or a database on `TEST_DATABASE_URL`'s server, and
/// a directory for its files.
fn new_database() -> (String, Database, std::path::PathBuf) {
    let name = format!(
        "invoices_{}_{}",
        std::process::id(),
        DATABASES.fetch_add(1, Ordering::Relaxed)
    );
    let files = std::env::temp_dir().join(format!("{name}_files"));
    let (url, database) = database(&name);
    (url, database, files)
}

fn database(name: &str) -> (String, Database) {
    match std::env::var("TEST_DATABASE_URL") {
        Ok(url) => {
            let (server, _) = url
                .rsplit_once('/')
                .expect("TEST_DATABASE_URL names a database");
            (
                format!("{server}/{name}"),
                Database::Server(server.to_owned(), name.to_owned()),
            )
        }
        Err(_) => {
            let file = std::env::temp_dir().join(format!("{name}.sqlite"));
            let file = file.to_string_lossy().into_owned();
            (
                format!("sqlite://{file}?mode=rwc&journal_mode=wal&busy_timeout=20000"),
                Database::File(file),
            )
        }
    }
}

/// One instance's configuration, pointed at `url`, with a seller, and its PDFs kept in `files`.
pub fn configure(url: &str, files: &std::path::Path) -> ApplicationBuilder {
    application(url, files).with_providers(|providers| {
        providers.add(InvoicesServiceProvider::new());
    })
}

/// An instance's settings and the tests' own migrations, without the package's provider.
pub fn application(url: &str, files: &std::path::Path) -> ApplicationBuilder {
    let files = files.to_owned();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DATABASE_URL", url),
            ("DB_MAX_CONNECTIONS", "4"),
            ("APP_KEY", APP_KEY),
            ("APP_URL", "http://shop.test"),
            ("INVOICES_SELLER_NAME", "Studio Nord GmbH"),
            ("INVOICES_SELLER_ADDRESS", "Lindenstraße 12"),
            ("INVOICES_SELLER_POSTCODE", "10115"),
            ("INVOICES_SELLER_CITY", "Berlin"),
            ("INVOICES_SELLER_COUNTRY", "DE"),
            ("INVOICES_SELLER_TAX_ID", "DE123456789"),
            ("INVOICES_SELLER_EMAIL", "billing@studio-nord.example"),
            ("INVOICES_DISK", "invoices"),
        ])
        .with_config(move |config, _| {
            config.filesystems.add_disk(
                "invoices",
                LocalDisk::new(files.to_string_lossy().into_owned()),
            );
        })
        .with_migrations(migrations())
}

/// `n` instances on a new, migrated database.
pub async fn cluster(n: usize) -> Cluster {
    cluster_with(n, |builder, _| builder).await
}

/// `n` instances on a new, migrated database, each configured further by `configure_each`,
/// which gets the instance's number.
pub async fn cluster_with(
    n: usize,
    configure_each: impl Fn(ApplicationBuilder, usize) -> ApplicationBuilder,
) -> Cluster {
    build(n, |url, files, i| configure_each(configure(url, files), i)).await
}

/// `n` instances on a new, migrated database, with `provider` in place of the default one.
pub async fn cluster_of(n: usize, provider: InvoicesServiceProvider) -> Cluster {
    build(n, |url, files, _| {
        let provider = provider.clone();
        application(url, files).with_providers(move |providers| {
            providers.add(provider);
        })
    })
    .await
}

async fn build(
    n: usize,
    make: impl Fn(&str, &std::path::Path, usize) -> ApplicationBuilder,
) -> Cluster {
    let (url, database, files) = new_database();
    let apps: Vec<Application> = (0..n).map(|i| make(&url, &files, i).create()).collect();
    apps[0]
        .command("migrate:fresh --force")
        .await
        .assert_successful();
    Cluster {
        apps,
        url,
        files,
        database,
    }
}

static USERS: AtomicU64 = AtomicU64::new(0);

pub async fn user(name: &str) -> User {
    let n = USERS.fetch_add(1, Ordering::Relaxed);
    create!(User {
        name,
        email: format!("{}{n}@example.com", name.to_lowercase()),
    })
    .await
    .unwrap()
}

/// VAT at `percent`, added to prices.
pub fn vat(percent: &str) -> Tax {
    Tax::new("VAT", percent)
}

/// The package's error inside a `laravel::Error`, or a panic naming the error that isn't one.
pub fn error(error: &laravel::Error) -> Error {
    Error::from_laravel(error)
        .cloned()
        .unwrap_or_else(|| panic!("not the package's error: {error}"))
}

/// An invoice to `buyer` for 3 hours of consulting at 1,200.00 with VAT 20% and 12 months of
/// hosting at 20.00 less 10% with VAT 20%, issued.
pub async fn consulting(buyer: &User) -> Invoice {
    Invoice::make()
        .buyer(buyer)
        .line(
            Line::new("Consulting", eur("1200.00"))
                .quantity(3)
                .unit("hour")
                .tax(vat("20")),
        )
        .line(
            Line::new("Hosting", eur("20.00"))
                .quantity(12)
                .unit("month")
                .discount_percent(10)
                .tax(vat("20")),
        )
        .issue()
        .await
        .unwrap()
}
