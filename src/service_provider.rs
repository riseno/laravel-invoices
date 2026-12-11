use std::collections::BTreeMap;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::numbering::Numbering;
use crate::{InvoicesConfig, Series};

laravel::db::migrations!(pub(crate) fn migrations = "database/migrations");

/// Registers invoices: the `invoices`, `invoice_lines` and `invoice_counters` migrations, the
/// `invoices::` views, the series documents are numbered in, and with the `pdf` feature the
/// signed download route, at `INVOICES_DOWNLOAD_PATH` unless `INVOICES_DOWNLOAD_ROUTE=false`,
/// and the `invoices:pdf` command. Booting fails, with an error that names
/// the setting, for a number pattern that could repeat a number and for settings that aren't
/// one of their values.
///
/// ```no_run
/// use laravel::Application;
/// use laravel_invoices::InvoicesServiceProvider;
///
/// let app = Application::configure().with_providers(|providers| {
///     providers.add(InvoicesServiceProvider::new());
/// });
/// # let _ = app;
/// ```
#[derive(Clone, Debug, Default)]
pub struct InvoicesServiceProvider {
    series: BTreeMap<String, Series>,
}

impl InvoicesServiceProvider {
    /// The provider, with the `invoice` and `credit_note` series the settings describe.
    ///
    /// ```
    /// let provider = laravel_invoices::InvoicesServiceProvider::new();
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number documents that name the series `name` (`Invoice::make().series(name)`) as
    /// `series` says, or replace `invoice` or `credit_note`.
    ///
    /// ```
    /// use laravel_invoices::{InvoicesServiceProvider, Reset, Series};
    ///
    /// let provider = InvoicesServiceProvider::new()
    ///     .series("pos", Series::new("POS-{number:6}").reset(Reset::Never));
    /// ```
    #[must_use]
    pub fn series(mut self, name: impl Into<String>, series: Series) -> Self {
        self.series.insert(name.into(), series);
        self
    }
}

impl ServiceProvider for InvoicesServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.views()
            .namespace("invoices", laravel::embed!("resources/views"));
        let config = app.config().section::<InvoicesConfig>().clone();
        app.instance(Numbering::new(&config, &self.series));
        #[cfg(feature = "pdf")]
        {
            app.commands().add::<crate::PdfCommand>();
            if config.download_route {
                app.routing().routes(move |route| {
                    route
                        .get(&config.download_path, crate::download)
                        .middleware(laravel::http::middleware::ValidateSignature);
                });
            }
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config().section::<InvoicesConfig>();
        config.check()?;
        app.resolve::<Numbering>().await?.check(config)?;
        Ok(())
    }
}
