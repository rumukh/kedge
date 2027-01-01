//! What sessions and prompts are called. Clients choose these names, and AHP allows any text. Sepulkit
//! saves each of them under an ID.

use uuid::Uuid;

/// For IDs made from names. Never change it, or saved sessions get other names.
const NAMESPACE: Uuid = Uuid::from_u128(0x6b65_6467_6500_4e61_ad65_7300_0000_0001);

/// The ID of whatever has this name. Agents only know this of their own session, see
/// [`SESSION_MARK`](crate::SESSION_MARK).
pub fn id_of(name: &str) -> Uuid {
    match Uuid::try_parse(name) {
        Ok(id) if id.to_string() == name => id,
        _ => Uuid::new_v5(&NAMESPACE, name.as_bytes()),
    }
}
