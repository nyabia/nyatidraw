use nyatidraw_api::{
    BrushMaterial, BrushMode, BrushSettings, DrawingTool, EditSettings, EditSource, FillSettings,
    GradientMode, LayerBlendMode, PencilTemplate, SelectionMode,
};

const LEGACY_MAGIC: &[u8; 8] = b"NYTOOL01";
const FILL_MAGIC: &[u8; 8] = b"NYTOOL02";
const GRADIENT_MAGIC: &[u8; 8] = b"NYTOOL03";
const COLORING_MAGIC: &[u8; 8] = b"NYTOOL04";
const WET_MAGIC: &[u8; 8] = b"NYTOOL05";
const SEPARATE_SMUDGE_MAGIC: &[u8; 8] = b"NYTOOL06";
const MATERIAL_MAGIC: &[u8; 8] = b"NYTOOL07";
const MAGIC: &[u8; 8] = b"NYTOOL08";
const TEXTURED_MAGIC: &[u8; 8] = b"NYTOOL09";
const LEGACY_EDITOR_TOOL_STATE_BYTES: usize = 85;
const GRADIENT_EDITOR_TOOL_STATE_BYTES: usize = 88;
pub const EDITOR_TOOL_STATE_BYTES: usize = 100;
pub const MAX_EDITOR_TOOL_STATE_BYTES: usize = EDITOR_TOOL_STATE_BYTES + 6 * BrushMaterial::BYTES;
const TOOLS: [DrawingTool; 13] = [
    DrawingTool::Move,
    DrawingTool::MoveSelection,
    DrawingTool::Pencil,
    DrawingTool::Pen,
    DrawingTool::Brush,
    DrawingTool::Eraser,
    DrawingTool::Wand,
    DrawingTool::Lasso,
    DrawingTool::RectangleSelection,
    DrawingTool::Eyedropper,
    DrawingTool::Fill,
    DrawingTool::Gradient,
    DrawingTool::MoveArtwork,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectBrushState {
    pub size_tenths: u16,
    pub opacity_u16: u16,
    pub settings: BrushSettings,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectToolState {
    pub tool: DrawingTool,
    pub pencil_template: PencilTemplate,
    pub last_painting_slot: u8,
    pub color: [u8; 4],
    pub background_color: [u8; 4],
    pub edit_settings: EditSettings,
    /// Stable brush slot order: 2H pencil, pen, dry brush, eraser, 2B pencil, smudge.
    pub remembered: [ProjectBrushState; 6],
}

#[must_use]
pub fn encode_editor_tool_state(state: &ProjectToolState) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(EDITOR_TOOL_STATE_BYTES);
    bytes.extend_from_slice(MAGIC);
    bytes.push(match state.tool {
        DrawingTool::Move => 0,
        DrawingTool::MoveSelection => 1,
        DrawingTool::Pencil => 2,
        DrawingTool::Pen => 3,
        DrawingTool::Brush => 4,
        DrawingTool::Eraser => 5,
        DrawingTool::Wand => 6,
        DrawingTool::Lasso => 7,
        DrawingTool::RectangleSelection => 8,
        DrawingTool::Eyedropper => 9,
        DrawingTool::Fill => 10,
        DrawingTool::Gradient => 11,
        DrawingTool::MoveArtwork => 12,
    });
    bytes.push(u8::from(
        state.pencil_template == PencilTemplate::Graphite2B,
    ));
    bytes.push(state.last_painting_slot);
    bytes.extend_from_slice(&state.color);
    bytes.extend_from_slice(&state.background_color);
    bytes.extend_from_slice(&[
        match state.edit_settings.source {
            EditSource::ActiveLayer => 0,
            EditSource::ReferenceLayers => 1,
            EditSource::AllVisible => 2,
        },
        state.edit_settings.tolerance,
        match state.edit_settings.selection_mode {
            SelectionMode::Replace => 0,
            SelectionMode::Add => 1,
            SelectionMode::Subtract => 2,
        },
        state.edit_settings.fill.gap_close_px,
        state.edit_settings.fill.expand_px,
        u8::from(state.edit_settings.fill.antialias),
    ]);
    for &brush in &state.remembered[..5] {
        encode_brush(&mut bytes, brush);
    }
    bytes.extend_from_slice(&[
        match state.edit_settings.fill_source {
            EditSource::ActiveLayer => 0,
            EditSource::ReferenceLayers => 1,
            EditSource::AllVisible => 2,
        },
        state.edit_settings.fill_tolerance,
    ]);
    bytes.push(match state.edit_settings.gradient_mode {
        GradientMode::ForegroundToTransparent => 0,
        GradientMode::ForegroundToBackground => 1,
    });
    encode_brush(&mut bytes, state.remembered[5]);
    debug_assert_eq!(bytes.len(), EDITOR_TOOL_STATE_BYTES);
    if state
        .remembered
        .iter()
        .any(|b| b.settings.material != BrushMaterial::PLAIN)
    {
        bytes[..8].copy_from_slice(TEXTURED_MAGIC);
        for brush in &state.remembered {
            bytes.extend_from_slice(&brush.settings.material.encode());
        }
    }
    bytes
}

fn encode_brush(bytes: &mut Vec<u8>, brush: ProjectBrushState) {
    bytes.extend_from_slice(&brush.size_tenths.to_le_bytes());
    bytes.extend_from_slice(&brush.opacity_u16.to_le_bytes());
    bytes.push(brush.settings.flags());
    bytes.extend_from_slice(&brush.settings.size_minimum_u16.to_le_bytes());
    bytes.extend_from_slice(&brush.settings.opacity_minimum_u16.to_le_bytes());
    bytes.extend_from_slice(&brush.settings.hardness_u16.to_le_bytes());
    bytes.push(brush.settings.smoothing);
}

/// Unknown or malformed optional settings return `None`; retain their original bytes.
#[must_use]
pub fn decode_editor_tool_state(bytes: &[u8]) -> Option<ProjectToolState> {
    let legacy = bytes.len() == LEGACY_EDITOR_TOOL_STATE_BYTES && bytes.starts_with(LEGACY_MAGIC);
    let fill_version = bytes.len() == 87 && bytes.starts_with(FILL_MAGIC);
    let gradient_version =
        bytes.len() == GRADIENT_EDITOR_TOOL_STATE_BYTES && bytes.starts_with(GRADIENT_MAGIC);
    let has_blend = (bytes.len() == EDITOR_TOOL_STATE_BYTES && bytes.starts_with(MAGIC))
        || (bytes.len() == MAX_EDITOR_TOOL_STATE_BYTES && bytes.starts_with(TEXTURED_MAGIC));
    let separate_smudge = has_blend
        || (bytes.len() == EDITOR_TOOL_STATE_BYTES && bytes.starts_with(SEPARATE_SMUDGE_MAGIC))
        || (bytes.len() == MAX_EDITOR_TOOL_STATE_BYTES && bytes.starts_with(MATERIAL_MAGIC));
    let wet_version =
        bytes.len() == GRADIENT_EDITOR_TOOL_STATE_BYTES && bytes.starts_with(WET_MAGIC);
    let coloring_version =
        bytes.len() == GRADIENT_EDITOR_TOOL_STATE_BYTES && bytes.starts_with(COLORING_MAGIC);
    let max_flags = if has_blend {
        u8::MAX
    } else if separate_smudge || wet_version {
        31
    } else if coloring_version {
        7
    } else if legacy || fill_version || gradient_version {
        3
    } else {
        return None;
    };
    let tool = *TOOLS.get(usize::from(bytes[8]))?;
    let pencil_template = match bytes[9] {
        0 => PencilTemplate::Mechanical2H,
        1 => PencilTemplate::Graphite2B,
        _ => return None,
    };
    let mut last_painting_slot = bytes[10];
    let color: [u8; 4] = bytes[11..15].try_into().ok()?;
    let background_color: [u8; 4] = bytes[15..19].try_into().ok()?;
    if color[3] == 0
        || background_color[3] == 0
        || last_painting_slot >= 5 + u8::from(separate_smudge)
    {
        return None;
    }
    let expected_slot = match tool {
        DrawingTool::Pencil => Some(if pencil_template == PencilTemplate::Graphite2B {
            4
        } else {
            0
        }),
        DrawingTool::Pen => Some(1),
        DrawingTool::Brush if last_painting_slot != 5 => Some(2),
        DrawingTool::Eraser => Some(3),
        _ => None,
    };
    if expected_slot.is_some_and(|slot| slot != last_painting_slot) {
        return None;
    }
    let edit_settings = decode_edit_settings(bytes, legacy)?;
    let mut remembered = decode_brushes(bytes, max_flags, separate_smudge)?;
    if !separate_smudge && remembered[2].settings.mode.is_wet() {
        remembered[5] = remembered[2];
        remembered[2] = ProjectBrushState {
            size_tenths: 50,
            opacity_u16: u16::MAX,
            settings: BrushSettings::default(),
        };
        if last_painting_slot == 2 {
            last_painting_slot = 5;
        }
    }
    Some(ProjectToolState {
        tool,
        pencil_template,
        last_painting_slot,
        color,
        background_color,
        edit_settings,
        remembered,
    })
}

fn decode_edit_source(tag: u8) -> Option<EditSource> {
    match tag {
        0 => Some(EditSource::ActiveLayer),
        1 => Some(EditSource::ReferenceLayers),
        2 => Some(EditSource::AllVisible),
        _ => None,
    }
}

fn decode_edit_settings(bytes: &[u8], legacy: bool) -> Option<EditSettings> {
    let source = decode_edit_source(bytes[19])?;
    let tolerance = bytes[20];
    let selection_mode = match bytes[21] {
        0 => SelectionMode::Replace,
        1 => SelectionMode::Add,
        2 => SelectionMode::Subtract,
        _ => return None,
    };
    let fill = FillSettings {
        gap_close_px: bytes[22],
        expand_px: bytes[23],
        antialias: match bytes[24] {
            0 => false,
            1 => true,
            _ => return None,
        },
    };
    if fill.gap_close_px > 8 || fill.expand_px > 64 {
        return None;
    }
    Some(EditSettings {
        source,
        tolerance,
        fill_source: if legacy {
            source
        } else {
            decode_edit_source(bytes[85])?
        },
        fill_tolerance: if legacy { tolerance } else { bytes[86] },
        selection_mode,
        gradient_mode: match bytes.get(87) {
            None | Some(0) => GradientMode::ForegroundToTransparent,
            Some(1) => GradientMode::ForegroundToBackground,
            _ => return None,
        },
        fill,
    })
}

const DEFAULT_SMUDGE: ProjectBrushState = ProjectBrushState {
    size_tenths: 50,
    opacity_u16: u16::MAX,
    settings: BrushSettings::for_smudge(),
};

fn decode_brushes(
    bytes: &[u8],
    max_flags: u8,
    separate_smudge: bool,
) -> Option<[ProjectBrushState; 6]> {
    let mut remembered = [DEFAULT_SMUDGE; 6];
    let tools = [
        DrawingTool::Pencil,
        DrawingTool::Pen,
        DrawingTool::Brush,
        DrawingTool::Eraser,
        DrawingTool::Pencil,
        DrawingTool::Brush,
    ];
    let (brush_bytes, _) = bytes[25..LEGACY_EDITOR_TOOL_STATE_BYTES].as_chunks::<12>();
    let smudge_bytes = if separate_smudge {
        Some(bytes[GRADIENT_EDITOR_TOOL_STATE_BYTES..].first_chunk::<12>()?)
    } else {
        None
    };
    for (index, ((slot, encoded), tool)) in remembered
        .iter_mut()
        .zip(brush_bytes.iter().chain(smudge_bytes))
        .zip(tools)
        .enumerate()
    {
        let flags = encoded[4];
        let mode = BrushMode::from_tag((flags >> 2) & 3)?;
        if flags > max_flags || (separate_smudge && mode.is_wet() != (index == 5)) {
            return None;
        }
        let number = |index| u16::from_le_bytes([encoded[index], encoded[index + 1]]);
        *slot = ProjectBrushState {
            size_tenths: number(0),
            opacity_u16: number(2),
            settings: BrushSettings {
                mode,
                blend_mode: LayerBlendMode::from_tag(flags >> 5)?,
                legacy_tip: max_flags < 31 || flags & 16 != 0,
                size_pressure: flags & 1 != 0,
                opacity_pressure: flags & 2 != 0,
                size_minimum_u16: number(5),
                opacity_minimum_u16: number(7),
                hardness_u16: number(9),
                smoothing: encoded[11],
                material: if bytes.len() == MAX_EDITOR_TOOL_STATE_BYTES {
                    let offset = EDITOR_TOOL_STATE_BYTES + index * BrushMaterial::BYTES;
                    BrushMaterial::decode(bytes.get(offset..offset + BrushMaterial::BYTES)?)?
                } else {
                    BrushMaterial::PLAIN
                },
            },
        };
        if !(1..=tool.max_size_tenths()).contains(&slot.size_tenths)
            || slot.opacity_u16 == 0
            || !slot.settings.valid_for(tool)
        {
            return None;
        }
        if max_flags != u8::MAX {
            slot.settings.migrate_hardness(tool, slot.size_tenths);
        }
    }
    Some(remembered)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_fixture() -> ([u8; LEGACY_EDITOR_TOOL_STATE_BYTES], ProjectToolState) {
        let fixture = [
            b'N', b'Y', b'T', b'O', b'O', b'L', b'0', b'1', 6, 1, 4, 21, 42, 63, 255, 65, 43, 21,
            255, 2, 37, 2, 8, 64, 1, 10, 0, 64, 156, 3, 152, 58, 88, 27, 0, 125, 37, 11, 0, 65,
            156, 3, 152, 58, 88, 27, 0, 125, 37, 12, 0, 66, 156, 3, 152, 58, 88, 27, 0, 125, 37,
            13, 0, 67, 156, 3, 152, 58, 88, 27, 0, 125, 37, 14, 0, 68, 156, 3, 152, 58, 88, 27, 0,
            125, 37,
        ];
        let expected = ProjectToolState {
            tool: DrawingTool::Wand,
            pencil_template: PencilTemplate::Graphite2B,
            last_painting_slot: 4,
            color: [21, 42, 63, 255],
            background_color: [65, 43, 21, 255],
            edit_settings: EditSettings {
                source: EditSource::AllVisible,
                tolerance: 37,
                fill_source: EditSource::AllVisible,
                fill_tolerance: 37,
                selection_mode: SelectionMode::Subtract,
                gradient_mode: GradientMode::ForegroundToTransparent,
                fill: FillSettings {
                    gap_close_px: 8,
                    expand_px: 64,
                    antialias: true,
                },
            },
            remembered: std::array::from_fn(|index| {
                if index == 5 {
                    return DEFAULT_SMUDGE;
                }
                ProjectBrushState {
                    size_tenths: 10 + u16::try_from(index).unwrap(),
                    opacity_u16: 40_000 + u16::try_from(index).unwrap(),
                    settings: BrushSettings {
                        mode: BrushMode::Soft,
                        blend_mode: LayerBlendMode::Normal,
                        legacy_tip: true,
                        size_pressure: true,
                        opacity_pressure: true,
                        size_minimum_u16: 15_000,
                        opacity_minimum_u16: 7_000,
                        hardness_u16: 32_000,
                        smoothing: 37,
                        material: nyatidraw_api::BrushMaterial::PLAIN,
                    },
                }
            }),
        };
        (fixture, expected)
    }

    #[test]
    fn legacy_fill_settings_migrate_without_changing_reference_or_tolerance() {
        // Product risk: reopening an old project must not alter a bucket fill.
        let (fixture, expected) = legacy_fixture();
        assert_eq!(decode_editor_tool_state(&fixture), Some(expected));
        let upgraded = encode_editor_tool_state(&expected);
        assert_eq!(upgraded.len(), EDITOR_TOOL_STATE_BYTES);
        assert_eq!(decode_editor_tool_state(&upgraded), Some(expected));
        let downgrade = |bytes: &mut [u8]| {
            for index in (29..85).step_by(12) {
                bytes[index] &= 7;
            }
        };
        let mut independent = expected;
        independent.edit_settings.fill_source = EditSource::ReferenceLayers;
        independent.edit_settings.fill_tolerance = 16;
        let mut fill_version = encode_editor_tool_state(&independent);
        fill_version.truncate(87);
        fill_version[..8].copy_from_slice(FILL_MAGIC);
        downgrade(&mut fill_version);
        assert_eq!(decode_editor_tool_state(&fill_version), Some(independent));
        independent.edit_settings.gradient_mode = GradientMode::ForegroundToBackground;
        let mut gradient_version = encode_editor_tool_state(&independent);
        gradient_version.truncate(GRADIENT_EDITOR_TOOL_STATE_BYTES);
        gradient_version[..8].copy_from_slice(GRADIENT_MAGIC);
        downgrade(&mut gradient_version);
        assert_eq!(
            decode_editor_tool_state(&gradient_version),
            Some(independent)
        );

        independent.remembered[2].settings.mode = BrushMode::Coloring;
        let mut coloring_version = encode_editor_tool_state(&independent);
        coloring_version.truncate(GRADIENT_EDITOR_TOOL_STATE_BYTES);
        coloring_version[..8].copy_from_slice(COLORING_MAGIC);
        downgrade(&mut coloring_version);
        independent.remembered[2].settings.hardness_u16 = u16::MAX;
        assert_eq!(
            decode_editor_tool_state(&coloring_version),
            Some(independent)
        );
    }

    #[test]
    fn old_wet_brush_moves_to_smudge_without_poisoning_dry_brush() {
        let (_, defaults) = legacy_fixture();
        for (tool, last_painting_slot) in [
            (DrawingTool::Brush, 2),
            (DrawingTool::Wand, 2),
            (DrawingTool::Pen, 1),
        ] {
            for mode in [BrushMode::Smudge, BrushMode::Blur] {
                let mut old = ProjectToolState {
                    tool,
                    last_painting_slot,
                    ..defaults
                };
                old.remembered[2].settings.mode = mode;
                old.remembered[2].size_tenths = 20_000;
                let mut bytes = encode_editor_tool_state(&old);
                bytes.truncate(GRADIENT_EDITOR_TOOL_STATE_BYTES);
                bytes[..8].copy_from_slice(WET_MAGIC);
                let migrated = decode_editor_tool_state(&bytes).unwrap();
                assert_eq!(migrated.tool, tool);
                let slot = if last_painting_slot == 2 {
                    5
                } else {
                    last_painting_slot
                };
                assert_eq!(migrated.last_painting_slot, slot);
                old.remembered[2].settings.hardness_u16 = 22_400;
                assert_eq!(migrated.remembered[5], old.remembered[2]);
                assert_eq!(migrated.remembered[2].settings, BrushSettings::default());
                assert_eq!(
                    decode_editor_tool_state(&encode_editor_tool_state(&migrated)),
                    Some(migrated),
                );
            }
        }
    }

    #[test]
    fn malformed_tool_records_are_rejected_without_overwriting_unknown_data() {
        // Product risk: malformed optional settings must not replace artwork or
        // reinterpret a different brush preset when reopened.
        let (fixture, expected) = legacy_fixture();
        let upgraded = encode_editor_tool_state(&expected);
        for (index, value) in [
            (0, 0),
            (8, 255),
            (9, 2),
            (10, 5),
            (14, 0),
            (18, 0),
            (19, 3),
            (21, 3),
            (22, 9),
            (23, 65),
            (24, 2),
            (29, 4),
            (36, 101),
        ] {
            let mut malformed = fixture;
            malformed[index] = value;
            assert!(
                decode_editor_tool_state(&malformed).is_none(),
                "invalid field {index}"
            );
        }
        for length in 0..fixture.len() {
            assert!(decode_editor_tool_state(&fixture[..length]).is_none());
        }
        let mut extended = fixture.to_vec();
        extended.push(0);
        assert!(decode_editor_tool_state(&extended).is_none());
        let mut invalid_gradient = upgraded.clone();
        invalid_gradient[87] = 2;
        assert!(decode_editor_tool_state(&invalid_gradient).is_none());
        let mut invalid_fill_source = upgraded;
        invalid_fill_source[85] = 3;
        assert!(decode_editor_tool_state(&invalid_fill_source).is_none());
        for tool in TOOLS {
            for template in [PencilTemplate::Mechanical2H, PencilTemplate::Graphite2B] {
                for slot in 0..6 {
                    let state = ProjectToolState {
                        tool,
                        pencil_template: template,
                        last_painting_slot: slot,
                        ..expected
                    };
                    let expected_slot = match tool {
                        DrawingTool::Pencil => Some(if template == PencilTemplate::Graphite2B {
                            4
                        } else {
                            0
                        }),
                        DrawingTool::Pen => Some(1),
                        DrawingTool::Brush if slot != 5 => Some(2),
                        DrawingTool::Eraser => Some(3),
                        _ => None,
                    };
                    let decoded = decode_editor_tool_state(&encode_editor_tool_state(&state));
                    let matching_slot = expected_slot.is_none_or(|value| value == slot);
                    assert_eq!(decoded, matching_slot.then_some(state));
                }
            }
        }
        let unknown = b"unknown future settings".to_vec();
        let original = unknown.clone();
        assert!(decode_editor_tool_state(&unknown).is_none());
        assert_eq!(unknown, original);
    }
}
