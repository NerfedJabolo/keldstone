use sha2::{Digest, Sha256};

pub(crate) fn sha256_hex(input: impl AsRef<[u8]>) -> String {
    let digest = Sha256::digest(input.as_ref());
    let mut output = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

pub(crate) fn pending_state_hash(state: &str) -> String {
    sha256_hex(state.as_bytes())
}

pub(crate) fn connection_config_key(
    organization_id: &str,
    issuer_url: &str,
    client_id: &str,
) -> String {
    let mut input =
        Vec::with_capacity(organization_id.len() + issuer_url.len() + client_id.len() + 2);
    input.extend_from_slice(organization_id.as_bytes());
    input.push(0);
    input.extend_from_slice(issuer_url.as_bytes());
    input.push(0);
    input.extend_from_slice(client_id.as_bytes());
    sha256_hex(input)
}
