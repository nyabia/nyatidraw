use crate::layout_store::PANELS;
use nyatidraw_api::{DockAxis, DockLayoutError, DockNode, DockTree, PanelKind};
const MAGIC: &[u8; 8] = b"NYDOCK05";
const MAX_BYTES: usize = 4096;

/// # Panics
/// Requires a validated `DockTree` with bounded, known panel identifiers.
#[must_use]
pub fn encode(tree: &DockTree) -> Vec<u8> {
    fn node(value: &DockNode, bytes: &mut Vec<u8>) {
        let panel_id =
            |panel| u8::try_from(PANELS.iter().position(|p| *p == panel).unwrap()).unwrap();
        match value {
            DockNode::Panel(panel) => bytes.extend([0, panel_id(*panel)]),
            DockNode::Tabs { active, panels } => {
                bytes.extend([
                    1,
                    u8::try_from(*active).unwrap(),
                    u8::try_from(panels.len()).unwrap(),
                ]);
                bytes.extend(panels.iter().map(|p| panel_id(*p)));
            }
            DockNode::Split {
                axis,
                first_per_mille,
                first,
                second,
            } => {
                bytes.extend([2, u8::from(*axis == DockAxis::Vertical)]);
                bytes.extend(first_per_mille.to_le_bytes());
                node(first, bytes);
                node(second, bytes);
            }
        }
    }
    let mut bytes = MAGIC.to_vec();
    bytes.push(u8::try_from(tree.top().len()).unwrap());
    for panel in tree.top() {
        bytes.push(u8::try_from(PANELS.iter().position(|p| p == panel).unwrap()).unwrap());
    }
    node(tree.root(), &mut bytes);
    bytes
}

/// # Errors
/// Rejects corrupt, oversized or invalid saved layouts.
pub fn decode(bytes: &[u8]) -> Result<DockTree, DockLayoutError> {
    fn byte(bytes: &mut &[u8]) -> Result<u8, DockLayoutError> {
        let (value, rest) = bytes.split_first().ok_or(DockLayoutError::CorruptPayload)?;
        *bytes = rest;
        Ok(*value)
    }
    fn panel(bytes: &mut &[u8], limit: usize) -> Result<PanelKind, DockLayoutError> {
        PANELS[..limit]
            .get(usize::from(byte(bytes)?))
            .copied()
            .ok_or(DockLayoutError::CorruptPayload)
    }
    fn node(bytes: &mut &[u8], depth: usize, limit: usize) -> Result<DockNode, DockLayoutError> {
        if depth > 16 {
            return Err(DockLayoutError::TooDeep);
        }
        Ok(match byte(bytes)? {
            0 => DockNode::Panel(panel(bytes, limit)?),
            1 => {
                let active = usize::from(byte(bytes)?);
                let len = usize::from(byte(bytes)?);
                if len == 0 || len > limit {
                    return Err(DockLayoutError::CorruptPayload);
                }
                let panels = (0..len)
                    .map(|_| panel(bytes, limit))
                    .collect::<Result<Vec<_>, _>>()?;
                DockNode::Tabs { active, panels }
            }
            2 => {
                let axis = match byte(bytes)? {
                    0 => DockAxis::Horizontal,
                    1 => DockAxis::Vertical,
                    _ => return Err(DockLayoutError::CorruptPayload),
                };
                let first_per_mille = u16::from_le_bytes([byte(bytes)?, byte(bytes)?]);
                DockNode::Split {
                    axis,
                    first_per_mille,
                    first: Box::new(node(bytes, depth + 1, limit)?),
                    second: Box::new(node(bytes, depth + 1, limit)?),
                }
            }
            _ => return Err(DockLayoutError::CorruptPayload),
        })
    }
    let legacy = bytes.starts_with(b"NYDOCK01");
    let combined_brush = legacy || bytes.starts_with(b"NYDOCK02");
    let pre_rail = combined_brush || bytes.starts_with(b"NYDOCK03");
    let old_format = pre_rail || bytes.starts_with(b"NYDOCK04");
    if bytes.len() > MAX_BYTES || !(bytes.starts_with(MAGIC) || old_format) {
        return Err(DockLayoutError::CorruptPayload);
    }
    let limit = if old_format { 12 } else { PANELS.len() };
    let mut remaining = &bytes[MAGIC.len()..];
    let mut top = if legacy {
        PanelKind::TOOLBARS[..3].to_vec()
    } else {
        let len = usize::from(byte(&mut remaining)?);
        if len
            > if old_format {
                3
            } else {
                PanelKind::TOOLBARS.len()
            }
        {
            return Err(DockLayoutError::CorruptPayload);
        }
        (0..len)
            .map(|_| panel(&mut remaining, limit))
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut root = node(&mut remaining, 0, limit)?;
    if !remaining.is_empty() {
        return Err(DockLayoutError::CorruptPayload);
    }
    if combined_brush {
        root = split_legacy_brush(root);
    }
    if old_format {
        top.extend_from_slice(&PanelKind::TOOLBARS[3..]);
    }
    Ok(DockTree::with_top(root, top)?.migrate_legacy_default(pre_rail))
}

fn split_legacy_brush(node: DockNode) -> DockNode {
    match node {
        DockNode::Panel(PanelKind::Brush) => DockTree::brush_stack(node),
        DockNode::Tabs { ref panels, .. } if panels.contains(&PanelKind::Brush) => {
            DockTree::brush_stack(node)
        }
        DockNode::Split {
            axis,
            first_per_mille,
            first,
            second,
        } => DockNode::Split {
            axis,
            first_per_mille,
            first: Box::new(split_legacy_brush(*first)),
            second: Box::new(split_legacy_brush(*second)),
        },
        _ => node,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_legacy_geometry_preserved(old: &[u8], restored: &DockTree) {
        let encoded = encode(restored);
        assert_eq!(encoded[8], 6);
        assert_eq!(&encoded[9..12], &old[9..12]);
        assert_eq!(&encoded[15..], &old[12..]);
    }

    #[test]
    fn previous_rail_moves_beside_canvas_only_for_the_unchanged_default() {
        let previous = b"NYDOCK04\x03\x07\x08\x09\
            \x02\x00\x1e\x00\x00\x01\x02\x00\x1a\x00\x00\x0b\
            \x02\x00\x50\x00\x02\x01\xf0\x00\x00\x04\x00\x0a\
            \x02\x00\x34\x03\x00\x00\x02\x01\xfa\x00\x00\x02\
            \x02\x01\x4a\x01\x00\x05\x01\x00\x02\x03\x06";
        let migrated = decode(previous).unwrap();
        assert_eq!(migrated, DockTree::safe_default());
        let DockNode::Split { second, .. } = migrated.root() else {
            panic!()
        };
        let DockNode::Split { second, .. } = second.as_ref() else {
            panic!()
        };
        assert!(matches!(second.as_ref(), DockNode::Split { first, .. }
            if first.as_ref() == &DockNode::Panel(PanelKind::BrushSizes)));

        let mut custom = *previous;
        custom[20] = 44;
        let restored = decode(&custom).unwrap();
        assert_legacy_geometry_preserved(&custom, &restored);
        assert_eq!(decode(&encode(&restored)), Ok(restored));
        assert_ne!(decode(&custom).unwrap(), DockTree::safe_default());
    }

    #[test]
    fn moved_new_toolbars_survive_saved_layout_recovery() {
        use nyatidraw_api::DockPosition;
        let mut tree = DockTree::safe_default();
        tree.dock_panel(PanelKind::Filters, PanelKind::Canvas, DockPosition::Right)
            .unwrap();
        tree.dock_toolbar_top(PanelKind::Timeline, Some(PanelKind::QuickColors))
            .unwrap();
        assert_eq!(decode(&encode(&tree)), Ok(tree));
    }

    #[test]
    fn migration_does_not_overwrite_saved_workspace_customizations() {
        let old_default = b"NYDOCK03\x03\x07\x08\x09\
            \x02\x00\x1e\x00\x00\x01\
            \x02\x00\x50\x00\x02\x01\x5e\x01\x00\x04\x02\x01\x90\x01\x00\x0a\x00\x0b\
            \x02\x00\x34\x03\x00\x00\x02\x01\xfa\x00\x00\x02\
            \x02\x01\x4a\x01\x00\x05\x01\x00\x02\x03\x06";
        assert_eq!(decode(old_default), Ok(DockTree::safe_default()));

        let stack = b"\x02\x01\x5e\x01\x00\x04\x02\x01\x90\x01\x00\x0a\x00\x0b";
        let mut combined = old_default.to_vec();
        let start = combined
            .windows(stack.len())
            .position(|window| window == stack)
            .unwrap();
        combined.splice(start..start + stack.len(), [0, 4]);
        combined[..8].copy_from_slice(b"NYDOCK02");
        assert_eq!(decode(&combined), Ok(DockTree::safe_default()));
        combined[..8].copy_from_slice(b"NYDOCK01");
        combined.drain(8..12);
        assert_eq!(decode(&combined), Ok(DockTree::safe_default()));

        let mut resized = *old_default;
        resized[14] = 31;
        let restored = decode(&resized).unwrap();
        assert_legacy_geometry_preserved(&resized, &restored);
        assert_eq!(decode(&encode(&restored)), Ok(restored));
        assert_ne!(decode(&resized).unwrap(), DockTree::safe_default());

        let mut intentionally_restored = *old_default;
        intentionally_restored[..8].copy_from_slice(b"NYDOCK04");
        let restored = decode(&intentionally_restored).unwrap();
        assert_ne!(restored, DockTree::safe_default());
        assert_legacy_geometry_preserved(&intentionally_restored, &restored);
        assert_eq!(decode(&encode(&restored)), Ok(restored));
    }
}
