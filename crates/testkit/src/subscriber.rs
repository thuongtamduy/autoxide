//! A `tracing` subscriber for one test ([`thread_subscriber`]).

use std::sync::OnceLock;

/// Installs `subscriber` as the default of the current thread until the guard is dropped, for a test that reads
/// its own logs or spans while other tests run in parallel. Use it instead of `tracing::subscriber::set_default`.
///
/// `tracing` remembers, for the whole process, whether anyone listens to each log or span site. While only one
/// subscriber is alive it asks only the default of the thread that reaches the site first — maybe the thread of
/// another test, with no subscriber — and then drops the site for everyone, this test included. Keeping one more
/// (empty) subscriber alive for the whole process makes `tracing` ask every live subscriber at each site.
pub fn thread_subscriber<S>(subscriber: S) -> tracing::subscriber::DefaultGuard
where
    S: tracing::Subscriber + Send + Sync + 'static,
{
    static KEEP_MANY: OnceLock<tracing::Dispatch> = OnceLock::new();
    KEEP_MANY.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    tracing::subscriber::set_default(subscriber)
}
