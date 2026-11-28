use super::{dir, hostname, write_private};
use crate::error::Result;
use openssl::asn1::Asn1Time;
use openssl::bn::{BigNum, MsbOption};
use openssl::ec::{EcGroup, EcKey};
use openssl::hash::MessageDigest;
use openssl::nid::Nid;
use openssl::pkey::{PKey, Private};
use openssl::x509::{X509Name, X509};

/// This PC's certificate and key, made on the first run: EC P-256, self-signed,
/// valid for 30 years. Tablets know the PC by its fingerprint.
pub struct Identity {
    pub cert: X509,
    pub key: PKey<Private>,
}

impl Identity {
    pub fn load() -> Result<Identity> {
        let (cert_path, key_path) = (dir().join("cert.pem"), dir().join("key.pem"));
        if let (Ok(cert), Ok(key)) = (std::fs::read(&cert_path), std::fs::read(&key_path)) {
            return Ok(Identity { cert: X509::from_pem(&cert)?, key: PKey::private_key_from_pem(&key)? });
        }

        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
        let key = PKey::from_ec_key(EcKey::generate(&group)?)?;

        let mut name = X509Name::builder()?;
        name.append_entry_by_nid(Nid::COMMONNAME, &format!("Screenlet on {}", hostname()))?;
        let name = name.build();

        let mut serial = BigNum::new()?;
        serial.rand(64, MsbOption::MAYBE_ZERO, false)?;
        let serial = serial.to_asn1_integer()?;
        let (from, to) = (Asn1Time::days_from_now(0)?, Asn1Time::days_from_now(30 * 365)?);

        let mut cert = X509::builder()?;
        cert.set_version(2)?;
        cert.set_serial_number(&serial)?;
        cert.set_subject_name(&name)?;
        cert.set_issuer_name(&name)?;
        cert.set_pubkey(&key)?;
        cert.set_not_before(&from)?;
        cert.set_not_after(&to)?;
        cert.sign(&key, MessageDigest::sha256())?;
        let cert = cert.build();

        write_private(&key_path, &key.private_key_to_pem_pkcs8()?)?;
        write_private(&cert_path, &cert.to_pem()?)?;

        Ok(Identity { cert, key })
    }

    pub fn der(&self) -> Vec<u8> {
        self.cert.to_der().unwrap_or_default()
    }
}
