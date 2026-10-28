use aes::cipher::generic_array::GenericArray;
use aes::cipher::{KeyIvInit, StreamCipher};
use aes::Aes128;
use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use cbc::cipher::{block_padding::NoPadding, BlockDecryptMut};
use ctr::Ctr64BE;

const MASTER_KEY_B64: &str = "UIlTTEMmmLfGowo/UC60x2H45W6MdGgTRfo/umg4754=";

pub struct OldAesKey {
    pub key: [u8; 16],
    pub nonce: [u8; 8],
}

pub fn derive_old_aes_key(key_id: &str) -> Result<OldAesKey> {
    let token = STANDARD.decode(key_id).context("keyId base64")?;
    if token.len() < 32 {
        return Err(anyhow!("keyId curto: {} bytes", token.len()));
    }
    let master = STANDARD.decode(MASTER_KEY_B64).context("master key")?;
    if master.len() != 32 {
        return Err(anyhow!("master key inválida"));
    }
    let iv = &token[..16];
    let encrypted = &token[16..];

    let mut buffer = encrypted.to_vec();
    let plain = cbc::Decryptor::<aes::Aes256>::new_from_slices(&master, iv)
        .map_err(|_| anyhow!("AES init"))?
        .decrypt_padded_mut::<NoPadding>(&mut buffer)
        .map_err(|_| anyhow!("AES decrypt"))?;
    if plain.len() < 24 {
        return Err(anyhow!("token decifrado curto"));
    }
    let mut key = [0u8; 16];
    let mut nonce = [0u8; 8];
    key.copy_from_slice(&plain[..16]);
    nonce.copy_from_slice(&plain[16..24]);
    Ok(OldAesKey { key, nonce })
}

pub fn decrypt_with_key(key: &OldAesKey, data: &[u8]) -> Vec<u8> {
    let mut buffer = data.to_vec();
    let mut iv = [0u8; 16];
    iv[..8].copy_from_slice(&key.nonce);
    let mut cipher = Ctr64BE::<Aes128>::new(
        GenericArray::from_slice(&key.key),
        GenericArray::from_slice(&iv),
    );
    cipher.apply_keystream(&mut buffer);
    buffer
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::{block_padding::NoPadding, BlockEncryptMut, KeyIvInit};
    use cbc::Encryptor;

    #[test]
    fn master_key_decodes() {
        let master = STANDARD.decode(MASTER_KEY_B64).unwrap();
        assert_eq!(master.len(), 32);
    }

    #[test]
    fn derives_key_and_nonce_from_generated_token() {
        let master = STANDARD.decode(MASTER_KEY_B64).unwrap();
        let key = [7u8; 16];
        let nonce = [9u8; 8];
        let iv = [3u8; 16];
        let mut plain = [0u8; 32];
        plain[..16].copy_from_slice(&key);
        plain[16..24].copy_from_slice(&nonce);

        let mut buffer = plain.to_vec();
        let encrypted = Encryptor::<aes::Aes256>::new_from_slices(&master, &iv)
            .unwrap()
            .encrypt_padded_mut::<NoPadding>(&mut buffer, plain.len())
            .unwrap()
            .to_vec();
        let mut token = iv.to_vec();
        token.extend_from_slice(&encrypted);
        let key_id = STANDARD.encode(token);

        let derived = derive_old_aes_key(&key_id).unwrap();
        assert_eq!(derived.key, key);
        assert_eq!(derived.nonce, nonce);
    }

    #[test]
    fn ctr_round_trip() {
        let key = OldAesKey {
            key: [1u8; 16],
            nonce: [2u8; 8],
        };
        let plain = b"fLaC and some audio bytes";
        let encrypted = decrypt_with_key(&key, plain);
        assert_ne!(&encrypted[..], &plain[..]);
        let decrypted = decrypt_with_key(&key, &encrypted);
        assert_eq!(&decrypted[..], &plain[..]);
    }
}
