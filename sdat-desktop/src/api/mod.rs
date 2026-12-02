//! TIDAL API access: the HTTP client and token cache, the legacy v1/v2
//! JSON models and the JSON:API (`openapi`) models.

pub use tonearm_core::api::*;


/// Starts blocking API work on a worker thread; awaiting it from the main loop gives the result.
/// Accepts core (`CoreError`) and app (`anyhow`) closures alike.
pub fn run<T: Send + 'static, E: Into<anyhow::Error> + Send + 'static>(f: impl FnOnce() -> Result<T, E> + Send + 'static) -> impl Future<Output = anyhow::Result<T>> {
    let work = gtk::gio::spawn_blocking(f);
    async move {
        match work.await {
            Ok(r) => r.map_err(Into::into),
            Err(_) => Err(anyhow::anyhow!("worker thread panicked")),
        }
    }
}
