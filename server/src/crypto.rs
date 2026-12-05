//! Compatibility with the protocol found in the supplied Android client.
//! Constants are extracted from that APK, not from another server implementation.
use aes::Aes128;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD},
};
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use hmac::{Hmac, Mac};
use md5::Md5;
use num_bigint::{BigInt, BigUint, RandBigInt};
use rand::{RngCore, rngs::OsRng};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use simple_asn1::{ASN1Block, from_der, to_der};

/// StringObfuscator::Obfuscate in the original client: XOR UTF-8 bytes with
/// 0xaa, then URL-safe base64 without padding. Profile names use this wire form.
pub fn profile_name(name: &str) -> String {
    URL_SAFE_NO_PAD.encode(name.as_bytes().iter().map(|b| b ^ 0xaa).collect::<Vec<_>>())
}

#[derive(Deserialize)]
pub struct Constants {
    pub default_key_base64: String,
    pub dh_prime_hex: String,
    pub dh_generator: u32,
    pub magic_prefix: String,
}

pub struct Crypto {
    key: [u8; 16],
    prime: BigUint,
    generator: BigUint,
    prefix: Vec<u8>,
}

pub struct Exchange {
    pub a: String,
    pub b: String,
    pub secret: Vec<u8>,
}

impl Crypto {
    pub fn new(constants: Constants) -> Result<Self, String> {
        let key = STANDARD
            .decode(constants.default_key_base64)
            .map_err(|e| e.to_string())?;
        let key: [u8; 16] = key
            .get(..16)
            .ok_or("default key is too short")?
            .try_into()
            .unwrap();
        Ok(Self {
            key,
            prime: BigUint::parse_bytes(constants.dh_prime_hex.as_bytes(), 16)
                .ok_or("invalid DH prime")?,
            generator: constants.dh_generator.into(),
            prefix: constants.magic_prefix.into_bytes(),
        })
    }

    fn unwrap_part(&self, text: &str) -> Result<Vec<u8>, String> {
        let data = URL_SAFE_NO_PAD
            .decode(text.trim_end_matches('='))
            .map_err(|e| e.to_string())?;
        data.strip_prefix(&self.prefix[..])
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "invalid public key prefix".into())
    }

    fn wrap_part(&self, bytes: &[u8]) -> String {
        let mut data = self.prefix.clone();
        data.extend_from_slice(bytes);
        URL_SAFE_NO_PAD.encode(data)
    }

    pub fn exchange(&self, a: &str, b: &str) -> Result<Exchange, String> {
        let mut ciphertext = self.unwrap_part(a)?;
        ciphertext.extend(self.unwrap_part(b)?);
        let der = decrypt(&self.key, &ciphertext)?;
        let blocks = from_der(&der).map_err(|e| e.to_string())?;
        let root = match blocks.first() {
            Some(ASN1Block::Sequence(_, fields)) if fields.len() == 2 => fields,
            _ => return Err("invalid public key sequence".into()),
        };
        let algorithm = root[0].clone();
        let bits = match &root[1] {
            ASN1Block::BitString(_, _, bytes) => bytes,
            _ => return Err("missing public key bits".into()),
        };
        let public_blocks = from_der(bits).map_err(|e| e.to_string())?;
        let public = match public_blocks.first() {
            Some(ASN1Block::Integer(_, number)) => number.to_biguint().ok_or("negative DH key")?,
            _ => return Err("invalid DH key".into()),
        };
        // Restrict the group to the one actually compiled into this game client.
        let parameters = match &algorithm {
            ASN1Block::Sequence(_, fields) => match fields.get(1) {
                Some(ASN1Block::Sequence(_, p)) => p,
                _ => return Err("missing DH parameters".into()),
            },
            _ => return Err("invalid key algorithm".into()),
        };
        let integer = |index: usize| match parameters.get(index) {
            Some(ASN1Block::Integer(_, number)) => number.to_biguint(),
            _ => None,
        };
        if integer(0).as_ref() != Some(&self.prime) || integer(1).as_ref() != Some(&self.generator)
        {
            return Err("unsupported DH parameters".into());
        }
        if public <= BigUint::from(1u32) || public >= &self.prime - 1u32 {
            return Err("invalid DH public key range".into());
        }
        let private = OsRng.gen_biguint(256) + BigUint::from(2u32);
        let server_public = self.generator.modpow(&private, &self.prime);
        let shared = public.modpow(&private, &self.prime).to_bytes_be();
        let secret = Sha256::digest(shared).to_vec();
        let public_integer = to_der(&ASN1Block::Integer(0, BigInt::from(server_public)))
            .map_err(|e| e.to_string())?;
        let response_der = to_der(&ASN1Block::Sequence(
            0,
            vec![
                algorithm,
                ASN1Block::BitString(0, public_integer.len() * 8, public_integer),
            ],
        ))
        .map_err(|e| e.to_string())?;
        let blob = encrypt(&self.key, &response_der);
        let split = blob.len() / 2;
        Ok(Exchange {
            a: self.wrap_part(&blob[..split]),
            b: self.wrap_part(&blob[split..]),
            secret,
        })
    }
}

pub fn encrypt(key: &[u8], plain: &[u8]) -> Vec<u8> {
    let mut iv = [0u8; 16];
    OsRng.fill_bytes(&mut iv);
    encrypt_with_iv(key, plain, &iv)
}

fn encrypt_with_iv(key: &[u8], plain: &[u8], iv: &[u8; 16]) -> Vec<u8> {
    let cipher = cbc::Encryptor::<Aes128>::new_from_slices(&key[..16], iv).unwrap();
    let encrypted = cipher.encrypt_padded_vec_mut::<Pkcs7>(plain);
    let mut data = iv.to_vec();
    data.extend(encrypted);
    data
}

pub fn decrypt(key: &[u8], blob: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() < 16 || blob.len() < 32 || !blob.len().is_multiple_of(16) {
        return Err("invalid AES payload length".into());
    }
    let cipher = cbc::Decryptor::<Aes128>::new_from_slices(&key[..16], &blob[..16])
        .map_err(|e| e.to_string())?;
    cipher
        .decrypt_padded_vec_mut::<Pkcs7>(&blob[16..])
        .map_err(|_| "invalid AES padding".into())
}

pub fn decode_game_value(key: &[u8], text: &str) -> Result<String, String> {
    let bytes = URL_SAFE
        .decode(text)
        .or_else(|_| URL_SAFE_NO_PAD.decode(text.trim_end_matches('=')))
        .map_err(|e| e.to_string())?;
    let data = bytes
        .strip_prefix(b"GIF89a")
        .ok_or("invalid game payload prefix")?;
    String::from_utf8(decrypt(key, data)?).map_err(|e| e.to_string())
}

pub fn verify_request(
    key: &[u8],
    query: &str,
    timestamp: &str,
    body: &[u8],
    digest: &str,
) -> Result<(), String> {
    if digest.len() != 32 {
        return Err("invalid request signature length".into());
    }
    let signature = (0..32)
        .step_by(2)
        .map(|i| u8::from_str_radix(&digest[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "invalid request signature")?;
    let mut mac = <Hmac<Md5> as Mac>::new_from_slice(key).map_err(|e| e.to_string())?;
    mac.update(query.as_bytes());
    mac.update(timestamp.as_bytes());
    mac.update(body);
    mac.verify_slice(&signature)
        .map_err(|_| "request signature mismatch".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_name_matches_original_apk_serializer() {
        assert_eq!(profile_name("Rad Camp 619"), "-MvOiunLx9qKnJuT");
        assert_eq!(profile_name(""), "");
        let encoded = profile_name("Учебный лагерь");
        let decoded: Vec<_> = URL_SAFE_NO_PAD
            .decode(encoded)
            .unwrap()
            .into_iter()
            .map(|b| b ^ 0xaa)
            .collect();
        assert_eq!(String::from_utf8(decoded).unwrap(), "Учебный лагерь");
    }
    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }
    #[test]
    fn cbc_matches_nist_sp800_38a_first_block() {
        let key = hex("2b7e151628aed2a6abf7158809cf4f3c");
        let iv: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let plain = hex("6bc1bee22e409f96e93d7e117393172a");
        let blob = encrypt_with_iv(&key, &plain, &iv);
        assert_eq!(
            &blob[16..32],
            hex("7649abac8119b246cee98e9b12e9197d").as_slice()
        );
        assert_eq!(decrypt(&key, &blob).unwrap(), plain);
    }
    #[test]
    fn hmac_matches_rfc2202_and_rejects_modified_body() {
        let key = vec![0x0b; 16];
        let expected = "9294727A3638BB1C13F48EF8158BFC9D";
        assert!(verify_request(&key, "Hi There", "", b"", expected).is_ok());
        assert!(verify_request(&key, "Hi There", "", b"modified", expected).is_err());
    }
}
