//! A screen's maker, model and serial number, from the EDID it sends: enough to tell
//! monitors apart and name them, without a system library for it.

use smithay::reexports::drm::control::{Device as ControlDevice, connector};

#[derive(Debug, Default, Clone, PartialEq)]
pub struct MonitorInfo {
    pub make: String,
    pub model: String,
    pub serial: String,
}

/// Reads the EDID a connector's screen sent, if it sent one.
pub fn for_connector(device: &impl ControlDevice, connector: connector::Handle) -> Option<MonitorInfo> {
    let props = device.get_properties(connector).ok()?;
    let (info, value) = props
        .into_iter()
        .filter_map(|(handle, value)| Some((device.get_property(handle).ok()?, value)))
        .find(|(info, _)| info.name().to_str() == Ok("EDID"))?;
    let blob = info.value_type().convert_value(value).as_blob()?;
    let data = device.get_property_blob(blob).ok()?;
    parse(&data).map(|mut m| {
        if let Some(name) = vendor_name(&m.make) {
            m.make = name;
        }
        m
    })
}

/// The base block: 128 bytes after a fixed header. `make` is the three-letter PNP id.
pub fn parse(edid: &[u8]) -> Option<MonitorInfo> {
    const HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
    if edid.len() < 128 || edid[..8] != HEADER {
        return None;
    }
    // three letters of five bits each, 1 = 'A'
    let id = u16::from_be_bytes([edid[8], edid[9]]);
    let make: String = [10, 5, 0].iter().map(|shift| char::from(((id >> shift) & 0x1f) as u8 + b'@')).collect();
    let product = u16::from_le_bytes([edid[10], edid[11]]);
    let number = u32::from_le_bytes([edid[12], edid[13], edid[14], edid[15]]);
    // four 18-byte slots: display descriptors start with three zero bytes, then their tag
    let (mut name, mut serial) = (None, None);
    for slot in edid[54..126].as_chunks::<18>().0 {
        if slot[..3] != [0, 0, 0] {
            continue;
        }
        let text = &slot[5..18];
        let end = text.iter().position(|&b| b == b'\n').unwrap_or(text.len());
        let text = String::from_utf8_lossy(&text[..end]).trim().to_string();
        match slot[3] {
            0xfc if !text.is_empty() => name = Some(text),
            0xff if !text.is_empty() => serial = Some(text),
            _ => {}
        }
    }
    Some(MonitorInfo {
        make,
        model: name.unwrap_or_else(|| format!("0x{product:04X}")),
        serial: serial.or_else(|| (number != 0).then(|| format!("0x{number:08X}"))).unwrap_or_default(),
    })
}

/// A PNP id's maker name, from the table hwdata installs (`hwdata/pnp.ids` in the data
/// directories), when it is there.
fn vendor_name(id: &str) -> Option<String> {
    let dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty());
    let dirs = dirs.as_deref().unwrap_or("/usr/local/share:/usr/share");
    dirs.split(':').find_map(|dir| {
        let table = std::fs::read_to_string(std::path::Path::new(dir).join("hwdata/pnp.ids")).ok()?;
        table.lines().find_map(|line| Some(line.strip_prefix(id)?.strip_prefix('\t')?.trim().to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A base block with the given PNP id, product code, serial number and descriptors.
    fn block(pnp: &str, product: u16, number: u32, descriptors: &[(u8, &str)]) -> Vec<u8> {
        let mut e = vec![0u8; 128];
        e[..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        let l: Vec<u16> = pnp.bytes().map(|b| (b - b'@') as u16).collect();
        e[8..10].copy_from_slice(&((l[0] << 10) | (l[1] << 5) | l[2]).to_be_bytes());
        e[10..12].copy_from_slice(&product.to_le_bytes());
        e[12..16].copy_from_slice(&number.to_le_bytes());
        // the first slot holds a detailed timing, as in real screens
        e[54] = 0x01;
        for (i, (tag, text)) in descriptors.iter().enumerate() {
            let at = 72 + i * 18;
            e[at + 3] = *tag;
            let mut t = text.as_bytes().to_vec();
            t.push(b'\n');
            t.resize(13, b' ');
            e[at + 5..at + 18].copy_from_slice(&t);
        }
        e
    }

    #[test]
    fn reads_the_maker_model_and_serial() {
        let named = block("SAM", 0x0d22, 0x4e423530, &[(0xfc, "C24F390"), (0xff, "H4ZN100183")]);
        assert_eq!(
            parse(&named),
            Some(MonitorInfo { make: "SAM".into(), model: "C24F390".into(), serial: "H4ZN100183".into() })
        );
        // no descriptors: the product code and serial number stand in
        let bare = block("AUO", 0x573d, 0, &[]);
        assert_eq!(parse(&bare), Some(MonitorInfo { make: "AUO".into(), model: "0x573D".into(), serial: "".into() }));
        assert_eq!(parse(&bare[..100]), None);
    }
}
