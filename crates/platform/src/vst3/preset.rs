//! The settings of a VST3 plug-in in one piece: Steinberg's open preset file format (`.vstpreset`,
//! described in `vstpresetfile.h` of the SDK, MIT). Projects keep settings in it, and the preset
//! files plug-in makers install are read with it.

use super::abi::Tuid;

const HEADER: usize = 48;
const ENTRY: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub class: Tuid,
    pub component: Vec<u8>,
    pub controller: Vec<u8>,
}

pub fn write(p: &Preset) -> Vec<u8> {
    let list = HEADER + p.component.len() + p.controller.len();
    let mut out = Vec::with_capacity(list + 8 + 2 * ENTRY);
    out.extend(b"VST3");
    out.extend(1i32.to_le_bytes());
    out.extend(super::id_text(&p.class).as_bytes());
    out.extend((list as i64).to_le_bytes());
    out.extend(&p.component);
    out.extend(&p.controller);
    let chunks = [(b"Comp", HEADER, p.component.len()), (b"Cont", HEADER + p.component.len(), p.controller.len())];
    let chunks: Vec<_> = chunks.into_iter().filter(|c| c.2 > 0).collect();
    out.extend(b"List");
    out.extend((chunks.len() as i32).to_le_bytes());
    for (id, at, size) in chunks {
        out.extend(id);
        out.extend((at as i64).to_le_bytes());
        out.extend((size as i64).to_le_bytes());
    }
    out
}

/// `None` when `bytes` is not such a file, or a damaged one.
pub fn read(bytes: &[u8]) -> Option<Preset> {
    let part = |at: usize, n: usize| bytes.get(at..at.checked_add(n)?);
    let long = |at: usize| Some(i64::from_le_bytes(part(at, 8)?.try_into().ok()?)).and_then(|v| usize::try_from(v).ok());
    if part(0, 4)? != b"VST3" {
        return None;
    }
    let class = super::id_from_text(std::str::from_utf8(part(8, 32)?).ok()?)?;
    let list = long(40)?;
    if part(list, 4)? != b"List" {
        return None;
    }
    let n = u32::from_le_bytes(part(list + 4, 4)?.try_into().ok()?) as usize;
    let mut p = Preset { class, component: Vec::new(), controller: Vec::new() };
    for at in (0..n.min(128)).map(|i| list + 8 + i * ENTRY) {
        let data = part(long(at + 4)?, long(at + 12)?)?;
        match part(at, 4)? {
            b"Comp" => p.component = data.to_vec(),
            b"Cont" => p.controller = data.to_vec(),
            _ => {}
        }
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_damage_is_noticed() {
        let p = Preset { class: *b"0123456789abcdef", component: vec![1, 2, 3], controller: vec![9; 40] };
        let bytes = write(&p);
        assert_eq!(read(&bytes), Some(p.clone()));
        let half = Preset { controller: Vec::new(), ..p };
        assert_eq!(read(&write(&half)), Some(half));
        // no cut and no changed byte may do more than fail
        for n in 0..bytes.len() {
            assert_eq!(read(&bytes[..n]), None, "cut to {n}");
            let mut b = bytes.clone();
            b[n] ^= 0xff;
            read(&b);
        }
    }
}
