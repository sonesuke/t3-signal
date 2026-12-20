//! Signs test X.509 certificates with an `rsa` 0.10 key.
//!
//! The `x509-cert` 0.2 certificate builder takes a signer through the `signature` 2 and `spki`
//! 0.7 traits, while `rsa` 0.10 implements `signature` 3 and `spki` 0.8. [`CertSigner`] carries a
//! PKCS#1 v1.5 SHA-256 signing key across: it signs with `rsa` and exposes the public key and the
//! signature through the traits the builder takes.

use rsa::PrivateKey;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::EncodePublicKey as _;
use rsa::sha2::Sha256;
use rsa::signature::SignatureEncoding as _;
use x509_cert::der::asn1::{AnyRef, BitString};
use x509_cert::der::{Decode as _, Document};
use x509_cert::spki::{
    AlgorithmIdentifier, EncodePublicKey, ObjectIdentifier, SignatureAlgorithmIdentifier,
    SignatureBitStringEncoding, SubjectPublicKeyInfoOwned,
};

/// `sha256WithRSAEncryption` (RFC 4055).
const SHA256_WITH_RSA_ENCRYPTION: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.11");

/// A PKCS#1 v1.5 SHA-256 certificate signer for the `x509-cert` 0.2 builder.
pub struct CertSigner {
    key: SigningKey<Sha256>,
    spki: SubjectPublicKeyInfoOwned,
}

impl CertSigner {
    pub fn new(key: &PrivateKey) -> Self {
        let der = key
            .to_public_key()
            .to_public_key_der()
            .expect("encode test public key SPKI");
        let spki = SubjectPublicKeyInfoOwned::from_der(der.as_bytes())
            .expect("decode test public key SPKI");
        Self {
            key: SigningKey::new(key.clone()),
            spki,
        }
    }

    /// The subject public key info of the signing key.
    pub fn spki(&self) -> SubjectPublicKeyInfoOwned {
        self.spki.clone()
    }
}

/// The public key of a [`CertSigner`], encoded as its subject public key info.
#[derive(Clone)]
pub struct CertPublicKey(SubjectPublicKeyInfoOwned);

impl EncodePublicKey for CertPublicKey {
    fn to_public_key_der(&self) -> x509_cert::spki::Result<Document> {
        Ok(Document::encode_msg(&self.0)?)
    }
}

impl signature::Keypair for CertSigner {
    type VerifyingKey = CertPublicKey;

    fn verifying_key(&self) -> CertPublicKey {
        CertPublicKey(self.spki.clone())
    }
}

impl SignatureAlgorithmIdentifier for CertSigner {
    type Params = AnyRef<'static>;

    const SIGNATURE_ALGORITHM_IDENTIFIER: AlgorithmIdentifier<AnyRef<'static>> =
        AlgorithmIdentifier {
            oid: SHA256_WITH_RSA_ENCRYPTION,
            parameters: Some(AnyRef::NULL),
        };
}

/// A PKCS#1 v1.5 signature produced by a [`CertSigner`].
pub struct CertSignature(Box<[u8]>);

impl SignatureBitStringEncoding for CertSignature {
    fn to_bitstring(&self) -> x509_cert::der::Result<BitString> {
        BitString::from_bytes(&self.0)
    }
}

impl signature::Signer<CertSignature> for CertSigner {
    fn try_sign(&self, msg: &[u8]) -> Result<CertSignature, signature::Error> {
        rsa::signature::Signer::try_sign(&self.key, msg)
            .map(|signature| CertSignature(signature.to_bytes()))
            .map_err(|_| signature::Error::new())
    }
}
