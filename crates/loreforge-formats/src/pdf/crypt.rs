//! The PDF standard security handler: files encrypted with an empty user password, which any
//! reader opens without asking (usually to restrict printing or copying), are decrypted here.
//!
//! Covers RC4 (revisions 2 to 4), AES-128 (revision 4) and AES-256 (revisions 5 and 6), and
//! tries the empty owner password too. A file that needs a real password cannot be read.

use aes::cipher::{Block, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Aes256};
use md5::{Digest, Md5};
use sha2::{Sha256, Sha384, Sha512};

use super::object::{Dictionary, Object, ObjectId};

/// The 32 bytes a password is padded with (PDF 32000-1, 7.6.3.3).
const PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// AES block size in bytes.
const BLOCK: usize = 16;

/// Why an encrypted file cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CryptError {
    /// A security handler or algorithm this reader does not implement.
    Unsupported(&'static str),
    /// The file needs a password to open.
    Password,
}

/// How strings or streams are encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Identity,
    Rc4,
    Aes128,
    Aes256,
}

/// The keys and methods of an encrypted file.
#[derive(Debug, Clone)]
pub(crate) struct Crypt {
    key: Vec<u8>,
    strings: Method,
    streams: Method,
    encrypt_metadata: bool,
}

impl Crypt {
    /// Open the security handler described by `encrypt` (the `/Encrypt` dictionary) with an
    /// empty password; `first_id` is the first string of the trailer's `/ID`.
    pub(crate) fn open(encrypt: &Dictionary, first_id: &[u8]) -> Result<Self, CryptError> {
        if !encrypt.has_name(b"Filter", b"Standard") {
            return Err(CryptError::Unsupported(
                "security handler other than Standard",
            ));
        }
        let version = encrypt.integer(b"V").unwrap_or(0);
        let revision = encrypt.integer(b"R").unwrap_or(0);
        let encrypt_metadata = !matches!(
            encrypt.get(b"EncryptMetadata"),
            Some(Object::Boolean(false))
        );
        let bytes = |key: &[u8]| {
            encrypt
                .get(key)
                .and_then(Object::as_string)
                .unwrap_or_default()
        };
        let (owner, user) = (bytes(b"O"), bytes(b"U"));
        let (strings, streams, key_length) = match version {
            1 => (Method::Rc4, Method::Rc4, 5),
            2 | 3 => {
                let bits = encrypt.integer(b"Length").unwrap_or(40);
                let length = usize::try_from(bits / 8).unwrap_or(5).clamp(5, 16);
                (Method::Rc4, Method::Rc4, length)
            }
            4 => {
                let strings = filter_method(encrypt, b"StrF")?;
                let streams = filter_method(encrypt, b"StmF")?;
                let length = if [strings, streams].contains(&Method::Aes128) {
                    16
                } else {
                    let bits = encrypt.integer(b"Length").unwrap_or(128);
                    usize::try_from(bits / 8).unwrap_or(16).clamp(5, 16)
                };
                (strings, streams, length)
            }
            5 => (
                filter_method(encrypt, b"StrF")?,
                filter_method(encrypt, b"StmF")?,
                32,
            ),
            _ => return Err(CryptError::Unsupported("unknown encryption version")),
        };
        let key = if version == 5 {
            aes256_file_key(encrypt, revision, owner, user)?
        } else {
            let permissions = encrypt.integer(b"P").unwrap_or(0);
            let derive = KeyInputs {
                owner,
                permissions,
                first_id,
                length: key_length,
                revision,
                encrypt_metadata,
            };
            rc4_family_key(&derive, user)?
        };
        Ok(Self {
            key,
            strings,
            streams,
            encrypt_metadata,
        })
    }

    /// Whether the XMP metadata stream is encrypted (`/EncryptMetadata`, true by default).
    pub(crate) fn encrypts_metadata(&self) -> bool {
        self.encrypt_metadata
    }

    /// Decrypt a string of object `id`.
    pub(crate) fn decrypt_string(&self, id: ObjectId, data: &[u8]) -> Vec<u8> {
        self.apply(self.strings, id, data, Direction::Decrypt)
    }

    /// Decrypt the data of stream `id`.
    pub(crate) fn decrypt_stream(&self, id: ObjectId, data: &[u8]) -> Vec<u8> {
        self.apply(self.streams, id, data, Direction::Decrypt)
    }

    /// Encrypt a string for object `id`.
    pub(crate) fn encrypt_string(&self, id: ObjectId, data: &[u8]) -> Vec<u8> {
        self.apply(self.strings, id, data, Direction::Encrypt)
    }

    /// Encrypt the data of stream `id`.
    pub(crate) fn encrypt_stream(&self, id: ObjectId, data: &[u8]) -> Vec<u8> {
        self.apply(self.streams, id, data, Direction::Encrypt)
    }

    fn apply(&self, method: Method, id: ObjectId, data: &[u8], direction: Direction) -> Vec<u8> {
        match method {
            Method::Identity => data.to_vec(),
            Method::Rc4 => rc4(&self.object_key(id, false), data),
            Method::Aes128 => {
                let key = self.object_key(id, true);
                match direction {
                    Direction::Decrypt => aes_cbc_decrypt::<Aes128>(&key, data),
                    Direction::Encrypt => aes_cbc_encrypt::<Aes128>(&key, data),
                }
            }
            Method::Aes256 => match direction {
                Direction::Decrypt => aes_cbc_decrypt::<Aes256>(&self.key, data),
                Direction::Encrypt => aes_cbc_encrypt::<Aes256>(&self.key, data),
            },
        }
    }

    /// The per-object key of RC4 and AES-128 (PDF 32000-1, algorithm 1).
    fn object_key(&self, id: ObjectId, aes: bool) -> Vec<u8> {
        let mut hasher = Md5::new();
        hasher.update(&self.key);
        hasher.update(&id.number.to_le_bytes()[..3]);
        hasher.update(id.generation.to_le_bytes());
        if aes {
            hasher.update(b"sAlT");
        }
        let hash = hasher.finalize();
        hash[..(self.key.len() + 5).min(16)].to_vec()
    }
}

#[derive(Debug, Clone, Copy)]
enum Direction {
    Decrypt,
    Encrypt,
}

/// The method of crypt filter `entry` (`/StrF` or `/StmF`) in a version 4 or 5 dictionary.
fn filter_method(encrypt: &Dictionary, entry: &[u8]) -> Result<Method, CryptError> {
    let name = encrypt
        .get(entry)
        .and_then(Object::as_name)
        .unwrap_or(b"Identity");
    if name == b"Identity" {
        return Ok(Method::Identity);
    }
    let filter = encrypt
        .get(b"CF")
        .and_then(Object::as_dictionary)
        .and_then(|filters| filters.get(name))
        .and_then(Object::as_dictionary)
        .ok_or(CryptError::Unsupported("missing crypt filter"))?;
    match filter.get(b"CFM").and_then(Object::as_name) {
        Some(b"V2") => Ok(Method::Rc4),
        Some(b"AESV2") => Ok(Method::Aes128),
        Some(b"AESV3") => Ok(Method::Aes256),
        Some(b"None") | None => Ok(Method::Identity),
        Some(_) => Err(CryptError::Unsupported("unknown crypt filter method")),
    }
}

/// What the RC4 and AES-128 file key is derived from.
struct KeyInputs<'data> {
    owner: &'data [u8],
    permissions: i64,
    first_id: &'data [u8],
    length: usize,
    revision: i64,
    encrypt_metadata: bool,
}

/// The file key for revisions 2 to 4, from the empty user password or, failing that, the empty
/// owner password.
fn rc4_family_key(inputs: &KeyInputs<'_>, user: &[u8]) -> Result<Vec<u8>, CryptError> {
    let key = derive_key(inputs, &[]);
    if user_password_matches(inputs, &key, user) {
        return Ok(key);
    }
    let user_password = owner_to_user_password(inputs, &[]);
    let key = derive_key(inputs, &user_password);
    if user_password_matches(inputs, &key, user) {
        Ok(key)
    } else {
        Err(CryptError::Password)
    }
}

/// `password` padded or cut to 32 bytes.
fn padded(password: &[u8]) -> [u8; 32] {
    let mut out = PADDING;
    let length = password.len().min(32);
    out[..length].copy_from_slice(&password[..length]);
    out[length..].copy_from_slice(&PADDING[..32 - length]);
    out
}

/// PDF 32000-1, algorithm 2.
fn derive_key(inputs: &KeyInputs<'_>, password: &[u8]) -> Vec<u8> {
    let mut hasher = Md5::new();
    hasher.update(padded(password));
    hasher.update(&inputs.owner[..inputs.owner.len().min(32)]);
    // `/P` is a signed 32-bit value, sometimes written unsigned; keep its low 32 bits.
    let permissions = u32::try_from(inputs.permissions.rem_euclid(1 << 32)).unwrap_or(0);
    hasher.update(permissions.to_le_bytes());
    hasher.update(inputs.first_id);
    if inputs.revision >= 4 && !inputs.encrypt_metadata {
        hasher.update([0xFF; 4]);
    }
    let mut hash: [u8; 16] = hasher.finalize().into();
    if inputs.revision >= 3 {
        for _ in 0..50 {
            hash = Md5::digest(&hash[..inputs.length]).into();
        }
    }
    hash[..inputs.length].to_vec()
}

/// PDF 32000-1, algorithms 4 and 5, compared with `/U`.
fn user_password_matches(inputs: &KeyInputs<'_>, key: &[u8], user: &[u8]) -> bool {
    if inputs.revision == 2 {
        return user.get(..32) == Some(&rc4(key, &PADDING)[..]);
    }
    let mut hasher = Md5::new();
    hasher.update(PADDING);
    hasher.update(inputs.first_id);
    let mut value = rc4(key, &hasher.finalize());
    for round in 1..=19_u8 {
        let round_key: Vec<u8> = key.iter().map(|byte| byte ^ round).collect();
        value = rc4(&round_key, &value);
    }
    user.get(..16) == Some(&value[..])
}

/// PDF 32000-1, algorithm 7: recover the user password from `/O` with an owner password.
fn owner_to_user_password(inputs: &KeyInputs<'_>, owner_password: &[u8]) -> Vec<u8> {
    let mut hash: [u8; 16] = Md5::digest(padded(owner_password)).into();
    if inputs.revision >= 3 {
        for _ in 0..50 {
            hash = Md5::digest(hash).into();
        }
    }
    let key = &hash[..inputs.length];
    let owner = &inputs.owner[..inputs.owner.len().min(32)];
    if inputs.revision == 2 {
        return rc4(key, owner);
    }
    (0..=19_u8).rev().fold(owner.to_vec(), |value, round| {
        let round_key: Vec<u8> = key.iter().map(|byte| byte ^ round).collect();
        rc4(&round_key, &value)
    })
}

/// The AES-256 file key (revisions 5 and 6) from the empty user or owner password.
fn aes256_file_key(
    encrypt: &Dictionary,
    revision: i64,
    owner: &[u8],
    user: &[u8],
) -> Result<Vec<u8>, CryptError> {
    let bytes = |key: &[u8]| {
        encrypt
            .get(key)
            .and_then(Object::as_string)
            .unwrap_or_default()
    };
    if user.len() < 48 || owner.len() < 48 {
        return Err(CryptError::Unsupported("short /U or /O"));
    }
    let hash = |salt: &[u8], extra: &[u8]| -> [u8; 32] {
        if revision >= 6 {
            hash_2b(b"", salt, extra)
        } else {
            Sha256::digest(salt).into()
        }
    };
    let attempts = [
        (
            &user[..32],
            &user[32..40],
            &user[40..48],
            &[][..],
            bytes(b"UE"),
        ),
        (
            &owner[..32],
            &owner[32..40],
            &owner[40..48],
            &user[..48],
            bytes(b"OE"),
        ),
    ];
    for (check, validation_salt, key_salt, extra, wrapped) in attempts {
        if hash(&[validation_salt, extra].concat(), extra)[..] == *check && wrapped.len() >= 32 {
            let intermediate = hash(&[key_salt, extra].concat(), extra);
            return Ok(aes256_unwrap(&intermediate, &wrapped[..32]));
        }
    }
    Err(CryptError::Password)
}

/// Decrypt the 32-byte wrapped file key: AES-256-CBC, zero IV, no padding.
fn aes256_unwrap(key: &[u8; 32], wrapped: &[u8]) -> Vec<u8> {
    let cipher = Aes256::new(&(*key).into());
    let mut previous = [0_u8; BLOCK];
    let mut out = Vec::with_capacity(wrapped.len());
    for chunk in wrapped.as_chunks::<BLOCK>().0 {
        let mut bytes = [0_u8; BLOCK];
        bytes.copy_from_slice(chunk);
        let mut block: Block<Aes256> = bytes.into();
        cipher.decrypt_block(&mut block);
        let plain: [u8; BLOCK] = block.into();
        out.extend(plain.iter().zip(previous).map(|(byte, mask)| byte ^ mask));
        previous = bytes;
    }
    out
}

/// PDF 2.0 (ISO 32000-2) algorithm 2.B, the revision 6 password hash. For the empty password
/// the salted input is `salt` (with the user key appended for owner checks) and `user_key`
/// is that same user key or empty.
fn hash_2b(password: &[u8], salt_and_key: &[u8], user_key: &[u8]) -> [u8; 32] {
    let mut hash: Vec<u8> = Sha256::digest([password, salt_and_key].concat()).to_vec();
    let mut round = 0_usize;
    loop {
        let unit = [password, &hash, user_key].concat();
        let repeated = unit.repeat(64);
        let encrypted = aes128_cbc_no_padding(&hash[..16], &hash[16..32], &repeated);
        let selector = encrypted[..16]
            .iter()
            .map(|&byte| u32::from(byte))
            .sum::<u32>()
            % 3;
        hash = match selector {
            0 => Sha256::digest(&encrypted).to_vec(),
            1 => Sha384::digest(&encrypted).to_vec(),
            _ => Sha512::digest(&encrypted).to_vec(),
        };
        round += 1;
        let last = usize::from(encrypted.last().copied().unwrap_or(0));
        if round >= 64 && last + 32 <= round {
            break;
        }
    }
    let mut out = [0_u8; 32];
    out.copy_from_slice(&hash[..32]);
    out
}

/// AES-128-CBC encryption of whole blocks, for algorithm 2.B.
fn aes128_cbc_no_padding(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let Ok(cipher) = Aes128::new_from_slice(key) else {
        return Vec::new();
    };
    let mut previous = [0_u8; BLOCK];
    previous.copy_from_slice(&iv[..BLOCK]);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.as_chunks::<BLOCK>().0 {
        let mut bytes = [0_u8; BLOCK];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = chunk[index] ^ previous[index];
        }
        let mut block: Block<Aes128> = bytes.into();
        cipher.encrypt_block(&mut block);
        previous = block.into();
        out.extend_from_slice(&previous);
    }
    out
}

/// RC4: the same operation encrypts and decrypts.
fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    if key.is_empty() {
        return data.to_vec();
    }
    let mut state: [u8; 256] = std::array::from_fn(|index| u8::try_from(index).unwrap_or(0));
    let mut j: u8 = 0;
    for index in 0..256 {
        j = j
            .wrapping_add(state[index])
            .wrapping_add(key[index % key.len()]);
        state.swap(index, usize::from(j));
    }
    let (mut i, mut j) = (0_u8, 0_u8);
    data.iter()
        .map(|byte| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(state[usize::from(i)]);
            state.swap(usize::from(i), usize::from(j));
            let index = state[usize::from(i)].wrapping_add(state[usize::from(j)]);
            byte ^ state[usize::from(index)]
        })
        .collect()
}

/// AES-CBC decryption of `iv || ciphertext` with PKCS#7 padding removed when present.
fn aes_cbc_decrypt<C: BlockCipherDecrypt + KeyInit>(key: &[u8], data: &[u8]) -> Vec<u8>
where
    // Both AES variants use 16-byte blocks; the bound lets `[u8; 16]` convert to a block.
    Block<C>: From<[u8; BLOCK]> + Into<[u8; BLOCK]>,
{
    let Ok(cipher) = C::new_from_slice(key) else {
        return Vec::new();
    };
    if data.len() < 2 * BLOCK {
        return Vec::new();
    }
    let mut previous = [0_u8; BLOCK];
    previous.copy_from_slice(&data[..BLOCK]);
    let mut out = Vec::with_capacity(data.len() - BLOCK);
    for chunk in data[BLOCK..].as_chunks::<BLOCK>().0 {
        let mut bytes = [0_u8; BLOCK];
        bytes.copy_from_slice(chunk);
        let mut block: Block<C> = bytes.into();
        cipher.decrypt_block(&mut block);
        let plain: [u8; BLOCK] = block.into();
        out.extend(plain.iter().zip(previous).map(|(byte, mask)| byte ^ mask));
        previous.copy_from_slice(chunk);
    }
    let padding = usize::from(out.last().copied().unwrap_or(0));
    if (1..=BLOCK).contains(&padding)
        && out.len() >= padding
        && out[out.len() - padding..]
            .iter()
            .all(|&byte| usize::from(byte) == padding)
    {
        out.truncate(out.len() - padding);
    }
    out
}

/// AES-CBC encryption with PKCS#7 padding, output `iv || ciphertext`.
///
/// The IV is derived from the key and the data rather than drawn at random: it only needs to
/// differ between different plaintexts, and a deterministic one keeps writes reproducible.
fn aes_cbc_encrypt<C: BlockCipherEncrypt + KeyInit>(key: &[u8], data: &[u8]) -> Vec<u8>
where
    Block<C>: From<[u8; BLOCK]> + Into<[u8; BLOCK]>,
{
    let Ok(cipher) = C::new_from_slice(key) else {
        return Vec::new();
    };
    let digest = Sha256::digest([key, data].concat());
    let mut previous = [0_u8; BLOCK];
    previous.copy_from_slice(&digest[..BLOCK]);
    let padding = BLOCK - data.len() % BLOCK;
    let mut plain = data.to_vec();
    // `padding` is 1..=16, so the cast cannot truncate.
    plain.resize(data.len() + padding, u8::try_from(padding).unwrap_or(16));
    let mut out = Vec::with_capacity(BLOCK + plain.len());
    out.extend_from_slice(&previous);
    for chunk in plain.as_chunks::<BLOCK>().0 {
        let mut bytes = [0_u8; BLOCK];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = chunk[index] ^ previous[index];
        }
        let mut block: Block<C> = bytes.into();
        cipher.encrypt_block(&mut block);
        previous = block.into();
        out.extend_from_slice(&previous);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc4_matches_the_reference_vector() {
        // The classic "Key" / "Plaintext" test vector.
        assert_eq!(
            rc4(b"Key", b"Plaintext"),
            [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]
        );
    }

    #[test]
    fn aes_round_trips_with_padding() {
        let key = [7_u8; 16];
        for length in [0_u8, 1, 15, 16, 17, 40] {
            let data: Vec<u8> = (0..length).collect();
            let encrypted = aes_cbc_encrypt::<Aes128>(&key, &data);

            assert_eq!(aes_cbc_decrypt::<Aes128>(&key, &encrypted), data);
        }
    }

    #[test]
    fn rc4_files_open_with_the_empty_password() {
        // A revision 3, 128-bit dictionary built with this module's own algorithms, as a
        // writer would: /O from the empty owner password, /U from the derived key.
        let id = b"0123456789abcdef";
        let owner = {
            // Encrypting the padded user password with the owner key gives /O.
            let mut hash: [u8; 16] = Md5::digest(PADDING).into();
            for _ in 0..50 {
                hash = Md5::digest(hash).into();
            }
            (0..=19_u8).fold(PADDING.to_vec(), |value, round| {
                let round_key: Vec<u8> = hash.iter().map(|byte| byte ^ round).collect();
                rc4(&round_key, &value)
            })
        };
        let inputs = KeyInputs {
            owner: &owner,
            permissions: -4,
            first_id: id,
            length: 16,
            revision: 3,
            encrypt_metadata: true,
        };
        let key = derive_key(&inputs, &[]);
        let mut hasher = Md5::new();
        hasher.update(PADDING);
        hasher.update(id);
        let user = (1..=19_u8).fold(rc4(&key, &hasher.finalize()), |value, round| {
            let round_key: Vec<u8> = key.iter().map(|byte| byte ^ round).collect();
            rc4(&round_key, &value)
        });
        let mut user_entry = user.clone();
        user_entry.resize(32, 0);
        let mut dictionary = Dictionary::default();
        dictionary.set(b"Filter", Object::Name(b"Standard".to_vec()));
        dictionary.set(b"V", Object::Integer(2));
        dictionary.set(b"R", Object::Integer(3));
        dictionary.set(b"Length", Object::Integer(128));
        dictionary.set(b"P", Object::Integer(-4));
        dictionary.set(b"O", Object::String(owner.clone()));
        dictionary.set(b"U", Object::String(user_entry));

        let crypt = Crypt::open(&dictionary, id).expect("empty password opens it");
        let object = ObjectId {
            number: 4,
            generation: 0,
        };

        assert_eq!(crypt.key, key);
        assert_eq!(owner_to_user_password(&inputs, &[]), PADDING);
        assert_eq!(
            crypt.decrypt_string(object, &crypt.encrypt_string(object, b"Dune")),
            b"Dune"
        );
    }

    #[test]
    fn other_handlers_are_unsupported() {
        let mut dictionary = Dictionary::default();
        dictionary.set(b"Filter", Object::Name(b"Adobe.PubSec".to_vec()));

        assert_eq!(
            Crypt::open(&dictionary, b"").map(|_| ()),
            Err(CryptError::Unsupported(
                "security handler other than Standard"
            ))
        );
    }
}
