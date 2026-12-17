use aes::Aes256;
use aes::cipher::block_padding::NoPadding;
use aes::cipher::{BlockDecryptMut, KeyIvInit};
use anyhow::{Result, anyhow, bail};

const WORDS: &[u8; 65] = b"Adobe AIR SDK (c) 2021 HARMAN Internation Industries Incorporated";

pub fn is_locked(data: &[u8]) -> bool {
    matches!(data.first(), Some(b'f' | b'c' | b'z')) && data.get(1..3) == Some(b"WS")
}

fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn key_of(head: &[u8]) -> u32 {
    let sum: usize = head.iter().map(|b| *b as usize).sum();
    let (front, back) = WORDS.split_at(sum % WORDS.len());
    let tail = format!(" EncryptSWF {sum}");

    back.iter().chain(front).chain(tail.as_bytes()).fold(0u32, |k, b| k.wrapping_mul(31).wrapping_add(*b as u32))
}

pub fn unlock(data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < 12 {
        bail!("this encrypted file is cut short");
    }

    let mut head = data[..8].to_vec();
    head[0] = head[0].to_ascii_uppercase();
    let key = key_of(&head);
    let len = (word(&data[8..]) ^ key) as usize;
    let end = len.checked_next_multiple_of(32).and_then(|n| n.checked_add(12)).filter(|n| n.saturating_add(32) <= data.len()).ok_or_else(|| anyhow!("this encrypted file is cut short or uses another key"))?;

    let mut iv = [head.as_slice(), &data[8..12], &key.to_le_bytes()].concat();
    iv.iter_mut().zip(WORDS).for_each(|(a, b)| *a ^= b);
    let secret: Vec<u8> = data[end..end + 32].chunks(4).enumerate().flat_map(|(i, c)| match i % 2 {
        0 => word(c).wrapping_add(key).to_le_bytes(),
        _ => word(c).wrapping_sub(key).to_le_bytes(),
    }).collect();
    let mut body = data[12..end].to_vec();
    let aes = cbc::Decryptor::<Aes256>::new_from_slices(&secret, &iv).map_err(|e| anyhow!("{e}"))?;
    aes.decrypt_padded_mut::<NoPadding>(&mut body).map_err(|e| anyhow!("{e}"))?;
    body.truncate(len);

    Ok([head, body].concat())
}

#[cfg(test)]
mod tests {
    use aes::cipher::BlockEncryptMut;

    use super::*;

    fn lock(data: &[u8], secret: [u8; 32]) -> Vec<u8> {
        let key = key_of(&data[..8]);
        let size = ((data.len() - 8) as u32 ^ key).to_le_bytes();
        let mut iv = [&data[..8], &size, &key.to_le_bytes()].concat();
        iv.iter_mut().zip(WORDS).for_each(|(a, b)| *a ^= b);
        let mut body = data[8..].to_vec();
        body.resize(body.len().next_multiple_of(32), 0);
        let len = body.len();
        cbc::Encryptor::<Aes256>::new_from_slices(&secret, &iv).unwrap().encrypt_padded_mut::<NoPadding>(&mut body, len).unwrap();
        let hidden = secret.chunks(4).enumerate().flat_map(|(i, c)| match i % 2 {
            0 => word(c).wrapping_sub(key).to_le_bytes(),
            _ => word(c).wrapping_add(key).to_le_bytes(),
        });
        let mut out = [&data[..8], &size, &body].concat();
        out.extend(hidden);
        out[0] = out[0].to_ascii_lowercase();

        out
    }

    #[test]
    fn locked_files_open() {
        let data: Vec<u8> = b"FWS\x20\x64\x00\x00\x00".iter().copied().chain((0..92u8).map(|i| i.wrapping_mul(3))).collect();
        let shut = lock(&data, std::array::from_fn(|i| (i as u8).wrapping_mul(7)));
        assert!(is_locked(&shut) && !is_locked(&data));
        assert_eq!(unlock(&shut).unwrap(), data);
        assert!(unlock(&shut[..40]).is_err());
    }
}
