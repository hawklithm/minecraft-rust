//! Clientbound map data, scoped to one server connection.
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoration {
    pub kind: u32,
    pub x: i8,
    pub y: i8,
    pub rotation: u8,
    pub name: Option<component_core::Tag>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientMap {
    pub scale: u8,
    pub locked: bool,
    pub colors: Vec<u8>,
    pub decorations: Vec<Decoration>,
}

#[derive(Debug, Clone, Default)]
pub struct MapState { maps: BTreeMap<u32, ClientMap> }

impl MapState {
    pub fn get(&self, id: u32) -> Option<&ClientMap> { self.maps.get(&id) }
    pub fn clear(&mut self) { self.maps.clear(); }

    /// Decode the entire packet before applying any changes.
    pub fn apply_packet(&mut self, payload: &[u8]) -> Result<(), component_core::Error> {
        use component_core::{Cursor, Error};
        let mut c = Cursor::new(payload, 0);
        let id = c.varint()?;
        let scale = c.byte()?;
        let locked = c.byte()? != 0;
        let decorations = if c.byte()? != 0 {
            let count = c.varint()? as usize;
            if count > c.remaining() / 5 { return Err(Error::Limit); }
            let mut markers = Vec::with_capacity(count);
            for _ in 0..count {
                let kind = c.varint()?;
                let x = c.byte()? as i8;
                let y = c.byte()? as i8;
                let rotation = c.byte()? & 15;
                let name = if c.byte()? != 0 { Some(c.nbt()?) } else { None };
                markers.push(Decoration { kind, x, y, rotation, name });
            }
            Some(markers)
        } else { None };
        let width = c.byte()? as usize;
        let patch = if width == 0 { None } else {
            let height = c.byte()? as usize;
            let x = c.byte()? as usize;
            let y = c.byte()? as usize;
            let len = c.varint()? as usize;
            if height == 0 || x + width > 128 || y + height > 128 || len != width * height {
                return Err(Error::Invalid);
            }
            Some((x, y, width, height, c.take(len)?.to_vec()))
        };
        if c.remaining() != 0 { return Err(Error::Invalid); }
        let map = self.maps.entry(id).or_insert_with(|| ClientMap {
            scale, locked, colors: vec![0; 128 * 128], decorations: Vec::new(),
        });
        map.scale = scale; map.locked = locked;
        if let Some(markers) = decorations { map.decorations = markers; }
        if let Some((x, y, width, height, pixels)) = patch {
            for row in 0..height {
                let start = x + (y + row) * 128;
                map.colors[start..start + width].copy_from_slice(&pixels[row * width..(row + 1) * width]);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patches_and_marker_replacements_are_atomic() {
        let mut maps = MapState::default();
        maps.apply_packet(&[7, 1, 1, 1, 1, 6, 127, 253, 3, 0, 2, 1, 4, 5, 2, 42, 43]).unwrap();
        let map = maps.get(7).unwrap();
        assert_eq!((map.scale, map.locked), (1, true));
        assert_eq!(&map.colors[5 * 128 + 4..5 * 128 + 6], &[42, 43]);
        assert_eq!(map.decorations[0], Decoration { kind: 6, x: 127, y: -3, rotation: 3, name: None });
        let before = map.clone();
        assert!(maps.apply_packet(&[7, 2, 0, 1, 0, 2, 1, 127, 5, 2, 44, 45]).is_err());
        assert_eq!(maps.get(7), Some(&before));
        maps.apply_packet(&[7, 1, 1, 1, 0, 0]).unwrap();
        assert!(maps.get(7).unwrap().decorations.is_empty());
        assert_eq!(maps.get(7).unwrap().colors[5 * 128 + 4], 42);
    }
}
