//! A loopback HTTPS server. Tests supply each ReceiveMessage or DeleteMessage
//! response only after inspecting the corresponding request.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::{
    HeaderMap, Request, Response,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use rsa::{RsaPrivateKey, pkcs1v15::SigningKey, pkcs8::EncodePrivateKey};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};
use x509_cert::{
    builder::{Builder, CertificateBuilder, Profile},
    der::{Encode, asn1::Ia5String},
    ext::pkix::{SubjectAltName, name::GeneralName},
    name::Name,
    spki::SubjectPublicKeyInfoOwned,
    time::Validity,
};

pub const HOST: &str = "sqs.us-east-1.amazonaws.com";
pub const URL: &str = "https://sqs.us-east-1.amazonaws.com/123456789012/alerts";

fn tls() -> &'static (TlsAcceptor, Vec<u8>) {
    static TLS: OnceLock<(TlsAcceptor, Vec<u8>)> = OnceLock::new();
    TLS.get_or_init(|| {
        let key = RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).unwrap();
        let signing = SigningKey::<sha2::Sha256>::new(key.clone());
        let subject: Name = format!("CN={HOST}").parse().unwrap();
        let profile = Profile::Leaf {
            issuer: subject.clone(),
            enable_key_agreement: false,
            enable_key_encipherment: true,
        };
        let mut builder = CertificateBuilder::new(
            profile,
            1u32.into(),
            Validity::from_now(Duration::from_secs(3600)).unwrap(),
            subject,
            SubjectPublicKeyInfoOwned::from_key(key.to_public_key()).unwrap(),
            &signing,
        )
        .unwrap();
        builder
            .add_extension(&SubjectAltName(vec![GeneralName::DnsName(
                Ia5String::new(HOST).unwrap(),
            )]))
            .unwrap();
        let cert = builder.build().unwrap().to_der().unwrap();
        let private = PrivatePkcs8KeyDer::from(key.to_pkcs8_der().unwrap().as_bytes().to_vec());
        // The fake uses the same ring provider as reqwest, only on loopback.
        #[expect(
            deprecated,
            reason = "the locked rustls ring provider lacks post-quantum key exchange"
        )]
        let server = ServerConfig::builder_with_provider(
            tokio_rustls::rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone().into()], private.into())
        .unwrap();
        (TlsAcceptor::from(Arc::new(server)), cert)
    })
}

pub fn client(addr: SocketAddr, cert: &[u8]) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .resolve(HOST, addr)
        .add_root_certificate(reqwest::Certificate::from_der(cert).unwrap())
}

pub struct Call {
    pub headers: HeaderMap,
    pub body: Value,
    response: oneshot::Sender<Response<Full<Bytes>>>,
}

impl Call {
    pub fn reply(self, status: u16, body: impl Into<Bytes>) {
        self.response
            .send(
                Response::builder()
                    .status(status)
                    .body(Full::new(body.into()))
                    .unwrap(),
            )
            .unwrap();
    }

    pub fn deliver(self, id: &str, handle: &str, body: &str) {
        self.reply(
            200,
            json!({"Messages": [{
                "MessageId": id, "ReceiptHandle": handle, "Body": body,
            }]})
            .to_string(),
        );
    }
}

pub struct FakeQueue {
    pub addr: SocketAddr,
    pub cert: &'static [u8],
    requests: mpsc::Receiver<Call>,
}

impl FakeQueue {
    pub async fn start() -> Self {
        let (tls, cert) = tls();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (send, requests) = mpsc::channel(4);
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let send = send.clone();
                tokio::spawn(async move {
                    let stream = tls.accept(tcp).await.unwrap();
                    let service = service_fn(move |req: Request<Incoming>| {
                        let send = send.clone();
                        async move {
                            assert_eq!(req.method(), "POST");
                            assert_eq!(req.uri(), "/");
                            let (parts, body) = req.into_parts();
                            let bytes = body.collect().await.unwrap().to_bytes();
                            let (response, rx) = oneshot::channel();
                            let call = Call {
                                headers: parts.headers,
                                body: serde_json::from_slice(&bytes).unwrap(),
                                response,
                            };
                            send.send(call).await.unwrap();
                            Ok::<_, Infallible>(rx.await.unwrap())
                        }
                    });
                    // The daemon may shut down during an outstanding long poll.
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Self {
            addr,
            cert,
            requests,
        }
    }

    async fn next(&mut self, action: &str) -> Call {
        let call = tokio::time::timeout(Duration::from_secs(15), self.requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(call.headers["host"], HOST);
        assert_eq!(call.headers["content-type"], "application/x-amz-json-1.0");
        assert_eq!(call.headers["x-amz-target"], action);
        assert_eq!(call.body["QueueUrl"], URL);
        call
    }

    pub async fn receive(&mut self) -> Call {
        self.next("AmazonSQS.ReceiveMessage").await
    }

    pub async fn delete(&mut self, handle: &str) -> Call {
        let call = self.next("AmazonSQS.DeleteMessage").await;
        assert_eq!(call.body, json!({"QueueUrl": URL, "ReceiptHandle": handle}));
        call
    }
}
