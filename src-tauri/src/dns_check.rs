//! A single user-initiated DNS question, isolated from system settings and
//! reference probes. Return error codes only: a DoH URL may be private.
use hickory_proto::{
    op::{Message, MessageType, OpCode, Query, ResponseCode},
    rr::{DNSClass, Name, RData, RecordType},
};
use rustls::{pki_types::ServerName, ClientConfig};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{lookup_host, TcpStream, UdpSocket},
    sync::oneshot,
    time::{timeout, Instant},
};

const DEADLINE: Duration = Duration::from_secs(5);
const MAX_WIRE: usize = u16::MAX as usize;
const MIME: &str = "application/dns-message";
type Check<T> = Result<T, &'static str>;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DnsProtocol {
    Udp,
    Tcp,
    Doh,
    Dot,
    Doq,
}

#[derive(Deserialize)]
pub struct ResolverRequest {
    pub protocol: DnsProtocol,
    pub server: String,
    pub port: u16,
    pub bootstrap: Option<String>,
    pub domain: String,
    pub ipv6: bool,
    pub compare: bool,
}

#[derive(Debug, Serialize)]
pub struct ResolverSample {
    pub elapsed_ms: u64,
    pub addresses: Vec<String>,
    pub code: Option<String>,
}

#[derive(Serialize)]
pub struct ResolverReport {
    pub custom: ResolverSample,
    pub system: Option<ResolverSample>,
}

struct Server {
    protocol: DnsProtocol,
    host: String,
    port: u16,
    bootstrap: Option<IpAddr>,
    url: Option<reqwest::Url>,
}

fn domain_valid(name: &str) -> bool {
    name.len() <= 253
        && !name.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && name.split('.').all(|s| {
            !s.is_empty()
                && s.len() <= 63
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

impl Server {
    fn parse(req: &ResolverRequest) -> Check<Self> {
        if req.port == 0
            || req.server.len() > 2048
            || req.server.contains(['\\', '\r', '\n', '\t', ' '])
        {
            return Err("invalid");
        }
        let (host, url) = if req.protocol == DnsProtocol::Doh {
            let url = reqwest::Url::parse(&req.server).map_err(|_| "invalid")?;
            if url.scheme() != "https"
                || url.port_or_known_default() != Some(req.port)
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err("invalid");
            }
            let host = url
                .host_str()
                .ok_or("invalid")?
                .trim_matches(['[', ']'])
                .to_owned();
            (host, Some(url))
        } else {
            (req.server.clone(), None)
        };
        let bootstrap = req
            .bootstrap
            .as_deref()
            .map(str::parse::<IpAddr>)
            .transpose()
            .map_err(|_| "invalid")?;
        if host.parse::<IpAddr>().is_ok() {
            if bootstrap.is_some() {
                return Err("invalid");
            }
        } else if !domain_valid(&host) {
            return Err("invalid");
        }
        Ok(Self {
            protocol: req.protocol,
            host,
            port: req.port,
            bootstrap,
            url,
        })
    }

    async fn address(&self) -> Check<SocketAddr> {
        if let Some(ip) = self.bootstrap.or_else(|| self.host.parse().ok()) {
            return Ok(SocketAddr::new(ip, self.port));
        }
        lookup_host((self.host.as_str(), self.port))
            .await
            .map_err(|_| "resolve")?
            .next()
            .ok_or("resolve")
    }

    async fn exchange(&self, wire: &[u8]) -> Check<Vec<u8>> {
        self.exchange_with_roots(wire, crate::engine::block_classifier::tls::webpki_roots())
            .await
    }

    async fn exchange_with_roots(
        &self,
        wire: &[u8],
        roots: Arc<rustls::RootCertStore>,
    ) -> Check<Vec<u8>> {
        if let Some(url) = &self.url {
            let tls = ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth();
            let mut builder = reqwest::Client::builder()
                .use_preconfigured_tls(tls)
                .https_only(true)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none());
            if let Some(ip) = self.bootstrap {
                builder = builder.resolve(&self.host, SocketAddr::new(ip, self.port));
            }
            let mut response = builder
                .build()
                .map_err(|_| "tls")?
                .post(url.clone())
                .header("Content-Type", MIME)
                .header("Accept", MIME)
                .body(wire.to_owned())
                .send()
                .await
                .map_err(|e| {
                    use std::error::Error;
                    let mut cause = e.source();
                    while let Some(err) = cause {
                        if err.is::<rustls::Error>() {
                            return "tls";
                        }
                        // io::Error::source skips its payload. Inspect nested
                        // transport errors without formatting the private URL.
                        cause = match err.downcast_ref::<std::io::Error>() {
                            Some(io) => io.get_ref().map(|inner| inner as &dyn Error),
                            None => err.source(),
                        };
                    }
                    if e.is_connect() {
                        "network"
                    } else {
                        "http"
                    }
                })?;
            let mime = response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .unwrap_or("")
                .trim();
            if response.status() != 200 || !mime.eq_ignore_ascii_case(MIME) {
                return Err("http");
            }
            let mut bytes = Vec::new();
            while let Some(part) = response.chunk().await.map_err(|_| "http")? {
                if bytes.len() + part.len() > MAX_WIRE {
                    return Err("dns");
                }
                bytes.extend_from_slice(&part);
            }
            return Ok(bytes);
        }
        let addr = self.address().await?;
        let bind = SocketAddr::new(
            if addr.is_ipv4() {
                [0; 4].into()
            } else {
                [0; 16].into()
            },
            0,
        );
        if self.protocol == DnsProtocol::Udp {
            let socket = UdpSocket::bind(bind).await.map_err(|_| "network")?;
            socket.connect(addr).await.map_err(|_| "network")?;
            socket.send(wire).await.map_err(|_| "network")?;
            let mut bytes = vec![0; MAX_WIRE];
            let n = socket.recv(&mut bytes).await.map_err(|_| "network")?;
            bytes.truncate(n);
            return Ok(bytes);
        }
        let mut frame = Vec::with_capacity(wire.len() + 2);
        frame.extend_from_slice(&(wire.len() as u16).to_be_bytes());
        frame.extend_from_slice(wire);
        if self.protocol == DnsProtocol::Tcp {
            return stream_query(
                TcpStream::connect(addr).await.map_err(|_| "network")?,
                &frame,
            )
            .await;
        }
        let mut tls = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        if self.protocol == DnsProtocol::Dot {
            let name = ServerName::try_from(self.host.clone()).map_err(|_| "invalid")?;
            let tcp = TcpStream::connect(addr).await.map_err(|_| "network")?;
            let stream = tokio_rustls::TlsConnector::from(Arc::new(tls))
                .connect(name, tcp)
                .await
                .map_err(|_| "tls")?;
            return stream_query(stream, &frame).await;
        }
        // RFC 9250: ALPN doq, zero message ID, one length-prefixed message
        // per direction. FIN is part of a successful answer.
        tls.alpn_protocols = vec![b"doq".to_vec()];
        let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls).map_err(|_| "tls")?;
        let mut endpoint = quinn::Endpoint::client(bind).map_err(|_| "network")?;
        endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(crypto)));
        let conn = endpoint
            .connect(addr, &self.host)
            .map_err(|_| "network")?
            .await
            .map_err(|e| match e {
                quinn::ConnectionError::TransportError(_)
                | quinn::ConnectionError::ConnectionClosed(_) => "tls",
                _ => "network",
            })?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(|_| "network")?;
        send.write_all(&frame).await.map_err(|_| "network")?;
        send.finish().map_err(|_| "network")?;
        let bytes = recv.read_to_end(MAX_WIRE + 2).await.map_err(|_| "dns")?;
        if bytes.len() < 2 || u16::from_be_bytes([bytes[0], bytes[1]]) as usize != bytes.len() - 2 {
            return Err("dns");
        }
        Ok(bytes[2..].to_vec())
    }
}

async fn stream_query(
    mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    frame: &[u8],
) -> Check<Vec<u8>> {
    stream.write_all(frame).await.map_err(|_| "network")?;
    let len = stream.read_u16().await.map_err(|_| "network")?;
    let mut bytes = vec![0; len as usize];
    stream.read_exact(&mut bytes).await.map_err(|_| "dns")?;
    Ok(bytes)
}

fn answer(bytes: &[u8], question: &Message) -> Check<Vec<String>> {
    let msg = Message::from_vec(bytes).map_err(|_| "dns")?;
    if msg.metadata.id != question.metadata.id
        || msg.metadata.message_type != MessageType::Response
        || msg.metadata.op_code != OpCode::Query
        || msg.queries != question.queries
    {
        return Err("dns");
    }
    if msg.metadata.truncation {
        return Err("truncated");
    }
    match msg.metadata.response_code {
        ResponseCode::NXDomain => return Err("nxdomain"),
        ResponseCode::NoError => (),
        ResponseCode::Refused => return Err("refused"),
        ResponseCode::ServFail => return Err("servfail"),
        _ => return Err("dns"),
    }
    // Never attribute an unrelated address in the answer to the queried name.
    let query = &question.queries[0];
    let mut owner = &query.name;
    for _ in 0..16 {
        let mut alias = None;
        let mut addresses = Vec::new();
        for rr in &msg.answers {
            if rr.name != *owner || rr.dns_class != DNSClass::IN {
                continue;
            }
            if let RData::CNAME(name) = &rr.data {
                alias = Some(&name.0);
            }
            if rr.record_type() == query.query_type() {
                if let Some(ip) = rr.data.ip_addr() {
                    addresses.push(ip.to_string());
                }
            }
        }
        if !addresses.is_empty() {
            return Ok(addresses);
        }
        owner = alias.ok_or("nodata")?;
    }
    Err("dns")
}

async fn sample(task: impl std::future::Future<Output = Check<Vec<String>>>) -> ResolverSample {
    let start = Instant::now();
    let result = timeout(DEADLINE, task).await.unwrap_or(Err("timeout"));
    ResolverSample {
        elapsed_ms: start.elapsed().as_millis() as u64,
        code: result.as_ref().err().map(|s| s.to_string()),
        addresses: result.unwrap_or_default(),
    }
}

async fn run(req: ResolverRequest) -> Check<ResolverReport> {
    let server = Server::parse(&req)?;
    if !domain_valid(&req.domain) {
        return Err("invalid");
    }
    let fqdn = format!("{}.", req.domain);
    let mut message = Message::query();
    message.metadata.recursion_desired = true;
    if matches!(server.protocol, DnsProtocol::Doh | DnsProtocol::Doq) {
        message.metadata.id = 0;
    }
    message.add_query(Query::query(
        Name::from_ascii(&fqdn).map_err(|_| "invalid")?,
        if req.ipv6 {
            RecordType::AAAA
        } else {
            RecordType::A
        },
    ));
    let wire = message.to_vec().map_err(|_| "invalid")?;
    let custom = sample(async { answer(&server.exchange(&wire).await?, &message) });
    let system = async {
        if !req.compare {
            return None;
        }
        Some(
            sample(async {
                let mut ips: Vec<_> = lookup_host((fqdn.as_str(), 0))
                    .await
                    .map_err(|_| "resolve")?
                    .filter(|addr| addr.is_ipv6() == req.ipv6)
                    .map(|addr| addr.ip().to_string())
                    .collect();
                ips.sort();
                ips.dedup();
                if ips.is_empty() {
                    Err("nodata")
                } else {
                    Ok(ips)
                }
            })
            .await,
        )
    };
    let (custom, system) = tokio::join!(custom, system);
    Ok(ResolverReport { custom, system })
}

#[derive(Default)]
pub struct Checks(parking_lot::Mutex<Option<(String, oneshot::Sender<()>)>>);

#[tauri::command]
pub fn cancel_resolver_check(checks: tauri::State<'_, Checks>, id: String) {
    let mut active = checks.0.lock();
    if active.as_ref().is_some_and(|(key, _)| *key == id) {
        active.take();
    }
}

#[tauri::command]
pub async fn check_resolver(
    checks: tauri::State<'_, Checks>,
    id: String,
    request: ResolverRequest,
) -> Check<ResolverReport> {
    let (cancel, cancelled) = oneshot::channel();
    *checks.0.lock() = Some((id.clone(), cancel));
    let result = tokio::select! {
        biased;
        _ = cancelled => Err("cancelled"),
        result = run(request) => result,
    };
    cancel_resolver_check(checks, id);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_proto::rr::{rdata::A, Record};
    use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
    use tokio::net::TcpListener;

    fn request(protocol: DnsProtocol, port: u16) -> ResolverRequest {
        ResolverRequest {
            protocol,
            port,
            server: if protocol == DnsProtocol::Doh {
                format!("https://target.test:{port}/dns-query")
            } else {
                "target.test".into()
            },
            bootstrap: Some("127.0.0.1".into()),
            domain: "example.test".into(),
            ipv6: false,
            compare: false,
        }
    }

    fn reply(bytes: &[u8]) -> Vec<u8> {
        let mut msg = Message::from_vec(bytes).unwrap();
        assert!(msg.metadata.recursion_desired);
        msg.metadata.message_type = MessageType::Response;
        msg.answers.push(Record::from_rdata(
            msg.queries[0].name.clone(),
            10,
            RData::A(A::new(192, 0, 2, 7)),
        ));
        msg.to_vec().unwrap()
    }

    fn question() -> Message {
        let mut msg = Message::new(0, MessageType::Query, OpCode::Query);
        msg.metadata.recursion_desired = true;
        msg.add_query(Query::query(
            Name::from_ascii("example.test.").unwrap(),
            RecordType::A,
        ));
        msg
    }

    #[test]
    fn checks_question_and_answer_owner() {
        let q = question();
        let mut msg = Message::from_vec(&reply(&q.to_vec().unwrap())).unwrap();
        msg.answers[0].name = Name::from_ascii("unrelated.test.").unwrap();
        assert_eq!(answer(&msg.to_vec().unwrap(), &q), Err("nodata"));
        msg.answers.clear();
        msg.metadata.response_code = ResponseCode::NXDomain;
        assert_eq!(answer(&msg.to_vec().unwrap(), &q), Err("nxdomain"));
        msg.metadata.id += 1;
        assert_eq!(answer(&msg.to_vec().unwrap(), &q), Err("dns"));
        msg.metadata.id -= 1;
        msg.queries[0].set_query_type(RecordType::AAAA);
        assert_eq!(answer(&msg.to_vec().unwrap(), &q), Err("dns"));
        msg.queries[0] = Query::query(Name::from_ascii("different.test.").unwrap(), RecordType::A);
        assert_eq!(answer(&msg.to_vec().unwrap(), &q), Err("dns"));
    }

    #[test]
    fn rejects_ambiguous_servers() {
        let mut req = request(DnsProtocol::Doh, 443);
        for s in [
            "http://target.test/",
            "https://target.test:8443/",
            "https://user@target.test/",
            "https://target.test/#foo",
        ] {
            req.server = s.to_owned();
            assert!(Server::parse(&req).is_err());
        }
        assert!(Server::parse(&request(DnsProtocol::Udp, 0)).is_err());
        assert!(Server::parse(&request(DnsProtocol::Tcp, 53)).is_ok());
        assert!(Server::parse(&request(DnsProtocol::Dot, 853)).is_ok());
    }

    async fn serve_frame(mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin) {
        let mut wire = vec![0; stream.read_u16().await.unwrap() as usize];
        stream.read_exact(&mut wire).await.unwrap();
        let bytes = reply(&wire);
        stream.write_u16(bytes.len() as u16).await.unwrap();
        stream.write_all(&bytes).await.unwrap();
        stream.flush().await.unwrap();
    }

    #[tokio::test]
    async fn loopback_udp_tcp_and_unreachable() {
        // A free UDP port may already be in use by a TCP listener.
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let udp_port = socket.local_addr().unwrap().port();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp_port = listener.local_addr().unwrap().port();
        let udp = async {
            let mut buf = [0; 512];
            let (n, from) = socket.recv_from(&mut buf).await.unwrap();
            socket.send_to(&reply(&buf[..n]), from).await.unwrap();
        };
        let tcp = async {
            serve_frame(listener.accept().await.unwrap().0).await;
        };
        let (a, b, _, _) = timeout(DEADLINE, async {
            tokio::join!(
                run(request(DnsProtocol::Udp, udp_port)),
                run(request(DnsProtocol::Tcp, tcp_port)),
                udp,
                tcp
            )
        })
        .await
        .unwrap();
        for report in [a, b] {
            let report = report.unwrap();
            assert_eq!(report.custom.addresses, ["192.0.2.7"]);
            assert!(report.system.is_none());
        }
        // Reserve a non-listening port so no concurrent test can claim it.
        let closed = tokio::net::TcpSocket::new_v4().unwrap();
        closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let failed = run(request(DnsProtocol::Tcp, closed.local_addr().unwrap().port()))
            .await
            .unwrap();
        assert_eq!(failed.custom.code.as_deref(), Some("network"));
        let failed = run(request(DnsProtocol::Udp, udp_port)).await.unwrap();
        assert_eq!(failed.custom.code.as_deref(), Some("timeout"));
    }

    fn certs() -> (rustls::ServerConfig, Arc<rustls::RootCertStore>) {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from(
                &include_bytes!("engine/block_classifier/test_certs/ca.der")[..],
            ))
            .unwrap();
        let cert = CertificateDer::from(
            &include_bytes!("engine/block_classifier/test_certs/target.test.der")[..],
        );
        let key = PrivatePkcs8KeyDer::from(
            &include_bytes!("engine/block_classifier/test_certs/target.test.key.der")[..],
        );
        let server = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key.into())
            .unwrap();
        (server, Arc::new(roots))
    }

    #[tokio::test]
    async fn verified_tls_http_and_bad_certificate() {
        let (config, roots) = certs();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let query = question().to_vec().unwrap();
        for (protocol, mime, trust) in [
            (DnsProtocol::Dot, MIME, true),
            (DnsProtocol::Doh, MIME, true),
            (DnsProtocol::Doh, "text/html", true),
            (DnsProtocol::Dot, MIME, false),
            (DnsProtocol::Doh, MIME, false),
        ] {
            let server = Server::parse(&request(protocol, port)).unwrap();
            let client = async {
                if trust {
                    server.exchange_with_roots(&query, roots.clone()).await
                } else {
                    server.exchange(&query).await
                }
            };
            let handle = async {
                let accepted = acceptor.accept(listener.accept().await.unwrap().0).await;
                if !trust {
                    assert!(accepted.is_err());
                    return;
                }
                let mut tls = accepted.unwrap();
                if protocol == DnsProtocol::Dot {
                    serve_frame(tls).await;
                    return;
                }
                let mut buf = Vec::new();
                while !buf.ends_with(b"\r\n\r\n") {
                    buf.push(tls.read_u8().await.unwrap());
                }
                assert!(buf.starts_with(b"POST /dns-query HTTP/1.1"));
                let mut wire = vec![0; query.len()];
                tls.read_exact(&mut wire).await.unwrap();
                assert_eq!(wire, query);
                let bytes = reply(&wire);
                tls.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n",
                        bytes.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
                tls.write_all(&bytes).await.unwrap();
                tls.shutdown().await.unwrap();
            };
            let (result, ()) = timeout(DEADLINE, async { tokio::join!(client, handle) })
                .await
                .unwrap();
            if !trust {
                assert_eq!(result, Err("tls"));
            } else if mime != MIME {
                assert_eq!(result, Err("http"));
            } else {
                assert_eq!(result.unwrap(), reply(&query));
            }
        }
    }

    #[tokio::test]
    async fn quic_length_and_fin() {
        let (mut tls, roots) = certs();
        tls.alpn_protocols = vec![b"doq".to_vec()];
        let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap();
        let endpoint = quinn::Endpoint::server(
            quinn::ServerConfig::with_crypto(Arc::new(crypto)),
            "127.0.0.1:0".parse().unwrap(),
        )
        .unwrap();
        let server = Server::parse(&request(
            DnsProtocol::Doq,
            endpoint.local_addr().unwrap().port(),
        ))
        .unwrap();
        let wire = question().to_vec().unwrap();
        let handle = async {
            let conn = endpoint.accept().await.unwrap().await.unwrap();
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            let data = recv.read_to_end(1024).await.unwrap();
            assert_eq!(data[..2], (wire.len() as u16).to_be_bytes());
            assert_eq!(data[2..], wire);
            let response = reply(&wire);
            send.write_all(&(response.len() as u16).to_be_bytes())
                .await
                .unwrap();
            send.write_all(&response).await.unwrap();
            send.finish().unwrap();
            let _ = send.stopped().await;
        };
        let (result, ()) = timeout(DEADLINE, async {
            tokio::join!(server.exchange_with_roots(&wire, roots), handle)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap(), reply(&wire));
    }
}
