//! Request middleware that negotiates and exposes locales.

use std::sync::Arc;

use keldstone::{Middleware, NextHttp, RequestContext, ResponseFuture};

use crate::locale::{AcceptLanguage, Locale, LocaleNegotiator, MAX_LANGUAGE_RANGES};
use crate::{Catalog, I18n};

fn request_locale<S>(ctx: &RequestContext<'_, S>, negotiator: &LocaleNegotiator) -> Locale {
    let values = ctx
        .headers()
        .iter()
        .filter(|header| header.name_eq_ignore_ascii_case("accept-language"))
        .filter_map(|header| std::str::from_utf8(header.value).ok())
        .take(MAX_LANGUAGE_RANGES);
    let accept = AcceptLanguage::from_header_values(values);
    negotiator.select(&accept).clone()
}

/// Negotiator-only middleware that inserts a [`Locale`] extension.
///
/// Mount it with `App::layer` or `Group::layer` before routes that read the
/// extension. A missing, malformed, or unsupported header falls back to the
/// configured default.
#[derive(Debug, Clone)]
pub struct LocaleMiddleware {
    negotiator: LocaleNegotiator,
}

impl LocaleMiddleware {
    /// Create middleware with a default locale and supported locales.
    pub fn new(default: Locale, available: impl IntoIterator<Item = Locale>) -> Self {
        Self {
            negotiator: LocaleNegotiator::new(default, available),
        }
    }

    /// Create middleware using a catalog's default and available locales.
    pub fn from_catalog(catalog: &Catalog) -> Self {
        Self {
            negotiator: LocaleNegotiator::from_catalog(catalog),
        }
    }

    /// Create middleware from a pre-configured negotiator.
    pub fn from_negotiator(negotiator: LocaleNegotiator) -> Self {
        Self { negotiator }
    }

    /// Borrow the configured negotiator.
    pub fn negotiator(&self) -> &LocaleNegotiator {
        &self.negotiator
    }
}

impl<S> Middleware<S> for LocaleMiddleware
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let locale = request_locale(&ctx, &self.negotiator);
            ctx.extensions_mut().insert(locale);
            next.run(ctx).await
        })
    }
}

/// Catalog-aware middleware that inserts [`Locale`] and [`I18n`] extensions.
///
/// The negotiated locale is chosen from the catalog's locales and its default
/// locale is the fallback. Handlers can use the [`I18n`] extension directly for
/// catalog lookups.
#[derive(Debug, Clone)]
pub struct I18nMiddleware {
    catalog: Arc<Catalog>,
    negotiator: LocaleNegotiator,
}

impl I18nMiddleware {
    /// Create middleware from a shared catalog.
    pub fn new(catalog: impl Into<Arc<Catalog>>) -> Self {
        let catalog = catalog.into();
        let negotiator = LocaleNegotiator::from_catalog(&catalog);
        Self {
            catalog,
            negotiator,
        }
    }

    /// Borrow the shared catalog.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Borrow the configured negotiator.
    pub fn negotiator(&self) -> &LocaleNegotiator {
        &self.negotiator
    }
}

impl<S> Middleware<S> for I18nMiddleware
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let locale = request_locale(&ctx, &self.negotiator);
            ctx.extensions_mut().insert(locale.clone());
            ctx.extensions_mut()
                .insert(I18n::new(Arc::clone(&self.catalog), locale));
            next.run(ctx).await
        })
    }
}
