//! Schematic sixel rendering of the visible world map.
//!
//! One map cell becomes one solid square. Terrain features and visible objects
//! (cities, ruins, sites, bags, stacks) are drawn in distinct palette colors.

use gallean_agent::protocol::ActRequest;

pub const PALETTE: [[u8; 3]; 22] = [
    [0, 0, 0],       // hidden / background
    [40, 100, 220],  // water
    [100, 150, 70],  // human meadow
    [100, 80, 130],  // undead
    [150, 80, 80],   // heretic
    [140, 110, 70],  // dwarf
    [130, 170, 80],  // neutral meadow
    [70, 140, 100],  // elf
    [20, 90, 30],    // forest
    [130, 130, 140], // mountain
    [190, 160, 110], // road
    [0, 220, 255],   // own city
    [255, 60, 120],  // enemy city
    [190, 100, 50],  // ruin
    [255, 220, 0],   // merchant
    [170, 80, 255],  // mage
    [255, 100, 40],  // mercenary camp
    [40, 220, 180],  // trainer
    [60, 150, 255],  // market
    [255, 0, 180],   // bag / chest
    [0, 255, 80],    // own unit
    [255, 30, 30],   // enemy unit
];

pub struct MapImage {
    pub width: usize,
    pub height: usize,
    pub cells: Vec<u8>,
}

impl MapImage {
    pub fn color_at(&self, x: usize, y: usize) -> u8 {
        self.cells
            .get(y.saturating_mul(self.width).saturating_add(x))
            .copied()
            .unwrap_or(0)
    }

    fn color_at_pixel(&self, px: usize, py: usize, cell_px: usize) -> u8 {
        self.color_at(px / cell_px, py / cell_px)
    }
}

pub fn map_image(request: &ActRequest) -> Option<MapImage> {
    let map = request.map.as_ref()?;
    if map.width <= 0 || map.height <= 0 {
        return None;
    }
    let width = map.width as usize;
    let height = map.height as usize;
    let mut cells = vec![0u8; width * height];

    for y in 0..height {
        for x in 0..width {
            let code = map.cell(x as i32, y as i32).unwrap_or(31);
            cells[y * width + x] = terrain_color(code);
        }
    }

    for object in &request.objects {
        let (x, y) = match object.kind.as_str() {
            "bag" => (object.x, object.y),
            "capital" | "city" | "ruin" | "merchant" | "mage" | "mercenary" | "trainer"
            | "market" => (object.entrance_x, object.entrance_y),
            _ => (object.x, object.y),
        };
        let color = object_color(&object.kind, object.own);
        if color != 0 && x >= 0 && y >= 0 && (x as usize) < width && (y as usize) < height {
            cells[y as usize * width + x as usize] = color;
        }
    }

    for stack in &request.stacks {
        if stack.x >= 0 && stack.y >= 0 && (stack.x as usize) < width && (stack.y as usize) < height
        {
            let color = if stack.own { 20 } else { 21 };
            cells[stack.y as usize * width + stack.x as usize] = color;
        }
    }

    Some(MapImage {
        width,
        height,
        cells,
    })
}

fn terrain_color(code: u8) -> u8 {
    if code == 31 {
        return 0;
    }
    let terrain = code % 8;
    let feature = code / 8;
    match feature {
        1 => 8,  // forest
        2 => 9,  // mountain
        3 => 10, // road
        _ => match terrain {
            0 => 2, // human
            1 => 3, // undead
            2 => 4, // heretic
            3 => 5, // dwarf
            4 => 6, // neutral meadow
            5 => 7, // elf
            6 => 1, // water
            _ => 0,
        },
    }
}

fn object_color(kind: &str, own: bool) -> u8 {
    match kind {
        "capital" | "city" => {
            if own {
                11
            } else {
                12
            }
        }
        "ruin" => 13,
        "merchant" => 14,
        "mage" => 15,
        "mercenary" => 16,
        "trainer" => 17,
        "market" => 18,
        "bag" => 19,
        _ => 0,
    }
}

/// Encodes the cell grid as a sixel sequence, with each cell rendered as a
/// square of `cell_px` pixels.
pub fn encode(image: &MapImage, cell_px: usize) -> Vec<u8> {
    let cell_px = cell_px.clamp(2, 16);
    let pixel_width = image.width * cell_px;
    let pixel_height = image.height * cell_px;
    let mut out = Vec::new();
    out.extend_from_slice(b"\x1bPq");
    out.extend_from_slice(format!("\"1;1;{pixel_width};{pixel_height}").as_bytes());

    for (index, color) in PALETTE.iter().enumerate() {
        let r = u16::from(color[0]) * 100 / 255;
        let g = u16::from(color[1]) * 100 / 255;
        let b = u16::from(color[2]) * 100 / 255;
        out.extend_from_slice(format!("#{index};2;{r};{g};{b}").as_bytes());
    }

    for band_y in (0..pixel_height).step_by(6) {
        let mut used = [false; PALETTE.len()];
        for x in 0..pixel_width {
            for dy in 0..6 {
                let y = band_y + dy;
                if y < pixel_height {
                    used[usize::from(image.color_at_pixel(x, y, cell_px))] = true;
                }
            }
        }

        let mut first = true;
        for (color_index, present) in used.iter().enumerate() {
            if !present {
                continue;
            }
            if !first {
                out.push(b'$');
            }
            first = false;
            out.extend_from_slice(format!("#{color_index}").as_bytes());

            let mut run: Option<(u8, usize)> = None;
            for x in 0..pixel_width {
                let mut mask = 0u8;
                for dy in 0..6 {
                    let y = band_y + dy;
                    if y < pixel_height
                        && usize::from(image.color_at_pixel(x, y, cell_px)) == color_index
                    {
                        mask |= 1 << dy;
                    }
                }
                let ch = b'?' + mask;
                run = match run {
                    Some((current, count)) if current == ch => Some((current, count + 1)),
                    Some((current, count)) => {
                        emit_run(&mut out, current, count);
                        Some((ch, 1))
                    }
                    None => Some((ch, 1)),
                };
            }
            if let Some((current, count)) = run {
                emit_run(&mut out, current, count);
            }
        }
        out.push(b'-');
    }
    out.extend_from_slice(b"\x1b\\");
    out
}

fn emit_run(out: &mut Vec<u8>, ch: u8, count: usize) {
    if count >= 4 {
        out.extend_from_slice(format!("!{count}").as_bytes());
        out.push(ch);
    } else {
        out.extend(std::iter::repeat_n(ch, count));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gallean_agent::protocol::*;

    fn request() -> ActRequest {
        ActRequest {
            version: VERSION,
            phase: Phase::World,
            player_id: 1,
            turn: 1,
            gold: 0,
            death_mana: 0,
            rune_mana: 0,
            life_mana: 0,
            infernal_mana: 0,
            grove_mana: 0,
            battle_unit: None,
            stacks: vec![StackView {
                id: "s".into(),
                owner: 1,
                x: 0,
                y: 0,
                movement: 3,
                own: true,
                units: vec![],
            }],
            cities: vec![],
            buildings: vec![],
            ruins: vec![],
            map: Some(MapView {
                width: 2,
                height: 2,
                rows: vec!["0A".into(), "6V".into()],
            }),
            objects: vec![MapObjectView {
                id: "m".into(),
                kind: "merchant".into(),
                name: "Merchant".into(),
                own: false,
                x: 0,
                y: 1,
                entrance_x: 1,
                entrance_y: 1,
            }],
            leader_upgrade: None,
            hotseat_turn: None,
            reward: None,
            dialog: None,
            income: None,
            objective: None,
            journal: JournalView::empty(),
            goals: vec![],
            battle_units: vec![],
            commands: vec![Command::EndTurn],
        }
    }

    #[test]
    fn paints_terrain_objects_and_units() {
        let image = map_image(&request()).unwrap();
        assert_eq!(image.color_at(0, 0), 20); // our stack overrides meadow
        assert_eq!(image.color_at(1, 0), 8); // forest feature
        assert_eq!(image.color_at(0, 1), 1); // water
        assert_eq!(image.color_at(1, 1), 14); // merchant overrides hidden tile
    }

    #[test]
    fn encodes_sixel_header_and_bands() {
        let image = map_image(&request()).unwrap();
        let bytes = encode(&image, 2);
        assert!(bytes.starts_with(b"\x1bPq\"1;1;4;4"));
        assert!(bytes.ends_with(b"\x1b\\"));
        assert!(bytes.windows(4).any(|window| window == b"#19;"));
        assert_eq!(bytes.iter().filter(|&&byte| byte == b'-').count(), 1);
    }
}
