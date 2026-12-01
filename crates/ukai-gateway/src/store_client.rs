//! How the gateway asks `ukai-store`: one lazily connected channel per
//! service, with the token the two share, and what the store's answers
//! mean to the gateway's own caller. The knowledge, report, and metrics
//! clients are each a typed client over [`connect`].

use std::time::Duration;

use tonic::metadata::{Ascii, MetadataValue};
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Request, Response, Status};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(20);

/// The channel to `ukai-store` at `url` (`http://ukai-store:50051`),
/// connecting on first use so the gateway starts without it, and the
/// `authorization` it is asked with.
pub fn connect(url: &str, token: &str) -> Result<(Channel, MetadataValue<Ascii>), String> {
    let channel = Endpoint::from_shared(url.to_owned())
        .map_err(|error| format!("{url}: {error}"))?
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(TIMEOUT)
        .connect_lazy();
    let mut token: MetadataValue<Ascii> = format!("Bearer {token}")
        .parse()
        .map_err(|_| "the store token is not a valid header value".to_owned())?;
    token.set_sensitive(true);
    Ok((channel, token))
}

/// `message` with the gateway's `token` for the store.
pub fn request<T>(token: &MetadataValue<Ascii>, message: T) -> Request<T> {
    let mut request = Request::new(message);
    request
        .metadata_mut()
        .insert("authorization", token.clone());
    request
}

/// What the store said to the gateway, as the gateway's caller should hear
/// it: the store refusing the gateway's own token is the gateway's failure,
/// not the caller's.
pub fn answer<T>(result: Result<Response<T>, Status>) -> Result<T, Status> {
    match result {
        Ok(response) => Ok(response.into_inner()),
        Err(status) if status.code() == Code::Unauthenticated => {
            tracing::warn!("ukai-store does not take the gateway's UKAI_STORE_TOKEN");
            Err(Status::internal(
                "the gateway cannot authenticate to its store",
            ))
        }
        Err(status) => Err(status),
    }
}
