// LOCAL ADDITION: see docs/VENDORED_PATCHES.md.

/// The text of a registry string value, ending in exactly one NUL.
///
/// The registry stores whatever bytes the writer gave it: a string value may
/// have no NUL, more than one, or an odd length. Upstream handed the bytes to
/// `ExpandEnvironmentStringsW` as they were, which reads on until it meets a
/// NUL somewhere past the buffer.
pub(crate) fn terminated_units(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|unit| *unit != 0)
        .chain(std::iter::once(0))
        .collect()
}
