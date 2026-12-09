use std::future::Future;
use std::sync::Arc;

/// The lifecycle exposed by the privileged supervisor, independently of IPC.
pub(crate) trait Engine: Send + Sync {
    type Configuration: Send;
    type Status;
    type Error;

    fn status(&self) -> Self::Status;
    fn start_engine(
        self: Arc<Self>,
        config: Self::Configuration,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
    fn stop_engine(&self) -> impl Future<Output = Result<(), Self::Error>> + Send;
}
