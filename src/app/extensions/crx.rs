use anyhow::{Context, Result, ensure};
use prost::Message;
use ring::signature::{
    self, ECDSA_P256_SHA256_ASN1, RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY,
    RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey,
};
use sha2::{Digest, Sha256};
use spki::SubjectPublicKeyInfoRef;

// SHA-256 of Google's production publisher key from components/crx_file/crx_verifier.cc.
const PUBLISHER_KEY: [u8; 32] = [
    0x61, 0xf7, 0xf2, 0xa6, 0xbf, 0xcf, 0x74, 0xcd, 0x0b, 0xc1, 0xfe, 0x24, 0x97, 0xcc, 0x9b, 0x04,
    0x25, 0x4c, 0x65, 0x8f, 0x79, 0xf2, 0x14, 0x53, 0x92, 0x86, 0x7e, 0xa8, 0x36, 0x63, 0x67, 0xcf,
];
const SIGNATURE_CONTEXT: &[u8] = b"CRX3 SignedData\0";
const MAX_HEADER: usize = 256 * 1024;

#[derive(Message)]
struct CrxHeader {
    #[prost(message, repeated, tag = "2")]
    rsa: Vec<Proof>,
    #[prost(message, repeated, tag = "3")]
    ecdsa: Vec<Proof>,
    #[prost(bytes, tag = "10000")]
    signed: Vec<u8>,
}

#[derive(Message)]
struct Proof {
    #[prost(bytes, tag = "1")]
    public_key: Vec<u8>,
    #[prost(bytes, tag = "2")]
    signature: Vec<u8>,
}

#[derive(Message)]
struct SignedData {
    #[prost(bytes, tag = "1")]
    id: Vec<u8>,
}

pub(super) fn verified_archive<'a>(raw: &'a [u8], id: &str) -> Result<(&'a [u8], Vec<u8>)> {
    let (prefix, rest) = raw.split_at_checked(12).context("Пакет CRX повреждён")?;
    ensure!(
        &prefix[..8] == b"Cr24\x03\0\0\0",
        "Ожидался подписанный пакет CRX3"
    );
    let header_size = u32::from_le_bytes(prefix[8..].try_into()?) as usize;
    ensure!(header_size <= MAX_HEADER, "Заголовок CRX слишком большой");
    let (header, archive) = rest
        .split_at_checked(header_size)
        .context("Заголовок CRX обрезан")?;
    let header = CrxHeader::decode(header)?;
    let signed = SignedData::decode(header.signed.as_slice())?;
    ensure!(
        signed.id.len() == 16 && extension_id(&signed.id) == id,
        "Пакет не соответствует выбранному расширению"
    );

    let mut message =
        Vec::with_capacity(SIGNATURE_CONTEXT.len() + 4 + header.signed.len() + archive.len());
    message.extend_from_slice(SIGNATURE_CONTEXT);
    message.extend_from_slice(&u32::try_from(header.signed.len())?.to_le_bytes());
    message.extend_from_slice(&header.signed);
    message.extend_from_slice(archive);

    let mut developer = None;
    let mut publisher = false;
    // У многих давних расширений (Google Переводчик, Tampermonkey, Adblock Plus,
    // Grammarly) ключ автора — RSA на 1024 бита. Chrome такой ключ принимает,
    // значит, и мы; от подписи самого магазина по-прежнему ждём RSA от 2048 бит.
    let rsa = header.rsa.iter().map(|p| (p, true));
    let ecdsa = header.ecdsa.iter().map(|p| (p, false));
    for (proof, is_rsa) in rsa.chain(ecdsa) {
        let hash: [u8; 32] = Sha256::digest(&proof.public_key).into();
        let is_publisher = hash == PUBLISHER_KEY;
        let is_developer = hash[..16] == signed.id;
        if !is_publisher && !is_developer {
            continue;
        }
        let algorithm: &dyn signature::VerificationAlgorithm = match (is_rsa, is_publisher) {
            (false, _) => &ECDSA_P256_SHA256_ASN1,
            (true, true) => &RSA_PKCS1_2048_8192_SHA256,
            (true, false) => &RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY,
        };
        let key = SubjectPublicKeyInfoRef::try_from(proof.public_key.as_slice())
            .map_err(|_| anyhow::anyhow!("Публичный ключ CRX повреждён"))?;
        let key_bytes = key
            .subject_public_key
            .as_bytes()
            .context("Неверный формат ключа CRX")?;
        UnparsedPublicKey::new(algorithm, key_bytes)
            .verify(&message, &proof.signature)
            .map_err(|_| anyhow::anyhow!("Подпись пакета CRX не прошла проверку"))?;
        publisher |= is_publisher;
        if is_developer {
            developer = Some(proof.public_key.clone());
        }
    }
    ensure!(publisher, "Пакет не подписан Chrome Web Store");
    Ok((
        archive,
        developer.context("Подпись автора расширения отсутствует")?,
    ))
}

fn extension_id(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|b| [char::from(b'a' + (b >> 4)), char::from(b'a' + (b & 15))])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair},
    };

    #[test]
    fn rejects_a_package_signed_only_by_its_author() -> Result<()> {
        let rng = SystemRandom::new();
        let signing_algorithm = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(signing_algorithm, &rng)
            .map_err(|_| anyhow::anyhow!("could not generate test key"))?;
        let key = EcdsaKeyPair::from_pkcs8(signing_algorithm, pkcs8.as_ref(), &rng)
            .map_err(|_| anyhow::anyhow!("could not read test key"))?;

        // P-256 SubjectPublicKeyInfo header, followed by the uncompressed SEC1 point.
        let mut spki = vec![
            0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06,
            0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
        ];
        spki.extend_from_slice(key.public_key().as_ref());
        let signed_id = Sha256::digest(&spki)[..16].to_vec();
        let id = extension_id(&signed_id);
        let signed = SignedData { id: signed_id }.encode_to_vec();
        let archive = b"example archive";
        let signed_size = u32::try_from(signed.len())?.to_le_bytes();
        let message = [SIGNATURE_CONTEXT, &signed_size, &signed, archive].concat();
        let signature = key
            .sign(&rng, &message)
            .map_err(|_| anyhow::anyhow!("could not sign test data"))?;
        let header = CrxHeader {
            rsa: Vec::new(),
            ecdsa: vec![Proof {
                public_key: spki,
                signature: signature.as_ref().to_vec(),
            }],
            signed,
        }
        .encode_to_vec();
        let header_size = u32::try_from(header.len())?.to_le_bytes();
        let mut raw = [b"Cr24\x03\0\0\0".as_slice(), &header_size, &header, archive].concat();

        let error = verified_archive(&raw, &id)
            .err()
            .context("missing publisher proof was accepted")?;
        assert!(error.to_string().contains("не подписан Chrome Web Store"));
        if let Some(last) = raw.last_mut() {
            *last ^= 1;
        }
        let error = verified_archive(&raw, &id)
            .err()
            .context("modified data was accepted")?;
        assert!(
            error
                .to_string()
                .contains("Подпись пакета CRX не прошла проверку")
        );
        Ok(())
    }
}
