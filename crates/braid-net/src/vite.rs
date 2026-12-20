//! Development-only HTTP to the local Vite server, not general outbound access.

use crate::HyperIo;
use braid_rt::{Duration, Runtime};
use bytes::Bytes;
use futures_util::future::{Either, select};
use http::{HeaderValue, Method, Request, Response, header, uri::PathAndQuery};
use http_body_util::{BodyExt, Empty, Limited};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    pin::pin,
};

const ADDRESS: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 5173));
const HOST: &str = "127.0.0.1:5173";
const MAX_BODY: usize = 8 * 1024 * 1024;

/// The maximum time we wait for one complete Vite response.
pub const DEADLINE: Duration = Duration::from_secs(3);

/// Fetches a local page or module. Only `Accept` is forwarded from the
/// browser. The address is fixed and redirects are not followed. Dropping
/// this future or reaching its deadline closes the upstream connection.
pub async fn fetch(
    rt: &impl Runtime,
    target: &PathAndQuery,
    head_only: bool,
    accept: Option<&HeaderValue>,
) -> io::Result<Response<Bytes>> {
    let request = async {
        let mut request = Request::new(Empty::<Bytes>::new());
        *request.method_mut() = if head_only { Method::HEAD } else { Method::GET };
        *request.uri_mut() = target.clone().into();
        request
            .headers_mut()
            .insert(header::HOST, HeaderValue::from_static(HOST));
        request
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
        if let Some(value) = accept {
            request.headers_mut().insert(header::ACCEPT, value.clone());
        }
        let stream = rt.connect_tcp(ADDRESS).await?;
        let (mut sender, connection) = hyper::client::conn::http1::handshake(HyperIo::new(stream))
            .await
            .map_err(io::Error::other)?;
        let receive = async {
            let (parts, body) = sender
                .send_request(request)
                .await
                .map_err(io::Error::other)?
                .into_parts();
            let body = Limited::new(body, MAX_BODY)
                .collect()
                .await
                .map_err(io::Error::other)?
                .to_bytes();
            Ok(Response::from_parts(parts, body))
        };
        match select(pin!(receive), pin!(connection)).await {
            Either::Left((response, _)) => response,
            Either::Right((closed, receive)) => {
                closed.map_err(io::Error::other)?;
                receive.await
            }
        }
    };
    rt.timeout(DEADLINE, request)
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}
