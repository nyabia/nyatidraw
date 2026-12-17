//! Image-only brushes. Each dab reads the previous dab's pixels, never its own writes.
use std::collections::{BTreeMap, BTreeSet};

use nyatidraw_api::{BrushMode, DrawingTool, LayerBlendMode, LayerId};
use nyatidraw_brush::BrushDab;
use nyatidraw_input::Point;
use nyatidraw_tiles::{TILE_BYTE_LEN, TILE_EDGE, TileKey};

use crate::{EditError, SelectionMask, circle_coverage};

const EDGE: i32 = TILE_EDGE.cast_signed();
const MAX_TILES: usize = 1024;
const MAX_WORK: u64 = 256 * 1024 * 1024;
type Pixel = [u8; 4];
type Tiles = BTreeMap<TileKey, Vec<u8>>;

#[derive(Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Rect {
    #[allow(clippy::cast_possible_truncation)]
    fn dab(dab: BrushDab) -> Result<Self, EditError> {
        let radius = f64::from(dab.radius_px);
        let maximum = f64::from(DrawingTool::Brush.max_size_tenths()) / 20.0;
        if !(0.0..=maximum).contains(&radius) {
            return Err(EditError::InvalidPaint);
        }
        // Reserve a source halo, including the preceding contact at a different pressure.
        let margin = maximum + 52.0;
        let range = (f64::from(i32::MIN) + margin)..=(f64::from(i32::MAX) - margin);
        let Point { x, y } = dab.center;
        if !range.contains(&x) || !range.contains(&y) {
            return Err(EditError::CoordinateOutOfRange);
        }
        Ok(Self {
            left: (x - radius).floor() as i32,
            top: (y - radius).floor() as i32,
            right: (x + radius).ceil() as i32,
            bottom: (y + radius).ceil() as i32,
        })
    }

    fn width(self) -> usize {
        (self.right - self.left).unsigned_abs() as usize
    }

    fn height(self) -> usize {
        (self.bottom - self.top).unsigned_abs() as usize
    }

    fn tiles(self, layer: LayerId) -> impl Iterator<Item = (TileKey, Self)> {
        let first = TileKey::from_pixel(layer, EDGE, self.left, self.top);
        let last = TileKey::from_pixel(layer, EDGE, self.right - 1, self.bottom - 1);
        (first.y..=last.y).flat_map(move |y| {
            (first.x..=last.x).map(move |x| {
                let left = x * EDGE;
                let top = y * EDGE;
                let bounds = Self {
                    left: self.left.max(left),
                    top: self.top.max(top),
                    right: self.right.min(left.saturating_add(EDGE)),
                    bottom: self.bottom.min(top.saturating_add(EDGE)),
                };
                (TileKey { x, y, ..first }, bounds)
            })
        })
    }

    fn index(self, x: i32, y: i32) -> usize {
        (y - self.top).unsigned_abs() as usize * self.width()
            + (x - self.left).unsigned_abs() as usize
    }
}

fn tile_index(x: i32, y: i32) -> usize {
    (y.rem_euclid(EDGE) * EDGE + x.rem_euclid(EDGE)).unsigned_abs() as usize
}

/// Bounds the writer's replay before a native stroke can enter its durable queue.
#[derive(Default)]
pub struct WetBudget {
    work: u64,
    tiles: BTreeSet<TileKey>,
}

impl WetBudget {
    /// # Errors
    /// Discard the entire gesture on an invalid contact or excessive replay work.
    pub fn admit(&mut self, layer: LayerId, dabs: &[BrushDab]) -> Result<(), EditError> {
        for &dab in dabs {
            let rect = Rect::dab(dab)?;
            if dab.radius_px == 0.0 || dab.opacity * dab.flow <= 0.0 {
                continue;
            }
            self.work += (rect.width() * rect.height()) as u64;
            if self.work > MAX_WORK {
                return Err(EditError::LimitExceeded);
            }
            for (key, _) in rect.tiles(layer) {
                self.tiles.insert(key);
                if self.tiles.len() > MAX_TILES {
                    return Err(EditError::LimitExceeded);
                }
            }
        }
        Ok(())
    }
}

/// Reusable source window and filter scratch. No page-sized or per-dab tile snapshots.
pub struct WetStroke {
    operation: PixelOperation,
    previous: Option<Point>,
    source: Vec<Pixel>,
    columns: Vec<[u32; 4]>,
    row: Vec<Pixel>,
}

enum PixelOperation {
    Smudge,
    Blur,
    Blend(LayerBlendMode, Pixel),
}

impl WetStroke {
    #[must_use]
    pub fn new(mode: BrushMode) -> Option<Self> {
        Some(Self::with_operation(match mode {
            BrushMode::Smudge => PixelOperation::Smudge,
            BrushMode::Blur => PixelOperation::Blur,
            _ => return None,
        }))
    }

    #[must_use]
    pub fn blend(mode: LayerBlendMode, color: [u8; 4]) -> Self {
        let [r, g, b, a] = color;
        Self::with_operation(PixelOperation::Blend(
            mode,
            [r.min(a), g.min(a), b.min(a), a],
        ))
    }

    fn with_operation(operation: PixelOperation) -> Self {
        Self {
            operation,
            previous: None,
            source: Vec::new(),
            columns: Vec::new(),
            row: Vec::new(),
        }
    }

    /// `edits` overrides the immutable base. Both contain full premultiplied linear tiles.
    /// Returns the subset changed in this update, including tiles cleared to transparent.
    /// # Errors
    /// Discard the stroke on malformed input or editing limit failure.
    pub fn paint<'a>(
        &mut self,
        layer: LayerId,
        dabs: &[BrushDab],
        alpha_locked: bool,
        selection: Option<&SelectionMask>,
        base: impl Fn(TileKey) -> Option<&'a [u8]>,
        edits: &mut Tiles,
    ) -> Result<BTreeSet<TileKey>, EditError> {
        let mut dirty = BTreeSet::new();
        for &dab in dabs {
            let dst = Rect::dab(dab)?;
            let previous = self.previous.replace(dab.center);
            if dab.radius_px == 0.0 || dab.opacity * dab.flow <= 0.0 {
                continue;
            }
            let source = if matches!(self.operation, PixelOperation::Blend(..)) {
                dst
            } else if matches!(self.operation, PixelOperation::Smudge) {
                let Some(previous) = previous.filter(|&p| p != dab.center) else {
                    continue;
                };
                let (src, weights) = drag_source(dst, dab.center, previous);
                if self.gather(src, layer, &base, edits)? {
                    self.drag(src.width(), dst, weights, alpha_locked);
                } else if alpha_locked
                    || !dst
                        .tiles(layer)
                        .any(|(key, _)| edits.contains_key(&key) || base(key).is_some())
                {
                    continue;
                }
                src
            } else {
                #[allow(clippy::cast_possible_truncation)]
                let halo = (dab.radius_px * 0.12).round().clamp(1.0, 48.0) as i32;
                let src = Rect {
                    left: dst.left - halo,
                    top: dst.top - halo,
                    right: dst.right + halo,
                    bottom: dst.bottom + halo,
                };
                if !self.gather(src, layer, &base, edits)? {
                    continue;
                }
                self.blur(
                    src.width(),
                    dst,
                    halo.unsigned_abs() as usize * 2 + 1,
                    alpha_locked,
                );
                src
            };
            let local = dab.to_local(i64::from(dst.left), i64::from(dst.top));
            for (key, bounds) in dst.tiles(layer) {
                let mut fresh = Vec::new();
                let tile = edits.get_mut(&key).unwrap_or(&mut fresh);
                let original = if tile.is_empty() { base(key) } else { None };
                if alpha_locked && tile.is_empty() && original.is_none() {
                    continue;
                }
                if original.is_some_and(|pixels| pixels.len() != TILE_BYTE_LEN)
                    || (!tile.is_empty() && tile.len() != TILE_BYTE_LEN)
                {
                    return Err(EditError::InvalidPaint);
                }
                if self.composite(
                    local,
                    dst,
                    bounds,
                    source.width(),
                    selection,
                    alpha_locked,
                    original,
                    tile,
                ) {
                    dirty.insert(key);
                    if !fresh.is_empty() {
                        if edits.len() >= MAX_TILES {
                            return Err(EditError::LimitExceeded);
                        }
                        edits.insert(key, fresh);
                    }
                }
            }
        }
        Ok(dirty)
    }

    fn gather<'a>(
        &mut self,
        src: Rect,
        layer: LayerId,
        base: &impl Fn(TileKey) -> Option<&'a [u8]>,
        edits: &Tiles,
    ) -> Result<bool, EditError> {
        self.source.resize(src.width() * src.height(), [0; 4]);
        let mut present = false;
        for (key, area) in src.tiles(layer) {
            let tile = edits.get(&key).map(Vec::as_slice).or_else(|| base(key));
            if tile.is_some_and(|pixels| pixels.len() != TILE_BYTE_LEN) {
                return Err(EditError::InvalidPaint);
            }
            present |= tile.is_some();
            for y in area.top..area.bottom {
                let index = src.index(area.left, y);
                let row = &mut self.source[index..index + area.width()];
                if let Some(pixels) = tile {
                    let start = tile_index(area.left, y);
                    row.copy_from_slice(&pixels.as_chunks::<4>().0[start..start + area.width()]);
                } else {
                    row.fill([0; 4]);
                }
            }
        }
        Ok(present)
    }

    // Bilinear back-tracing. In-place writes only retire already consumed taps.
    fn drag(&mut self, stride: usize, dst: Rect, weights: [u32; 4], alpha_locked: bool) {
        for y in 0..dst.height() {
            for x in 0..dst.width() {
                let index = y * stride + x;
                let below = index + stride;
                let [left, right, lower_left, lower_right] =
                    [index, index + 1, below, below + 1].map(|tap| self.source[tap]);
                let sum = std::array::from_fn(|ch| {
                    u32::from(left[ch]) * weights[0]
                        + u32::from(right[ch]) * weights[1]
                        + u32::from(lower_left[ch]) * weights[2]
                        + u32::from(lower_right[ch]) * weights[3]
                });
                self.source[index] = filtered(sum, 65_536, alpha_locked);
            }
        }
    }

    // Sliding column and row sums keep blur work linear in contact area. Round only once.
    fn blur(&mut self, stride: usize, dst: Rect, size: usize, alpha_locked: bool) {
        let divisor = u32::try_from(size * size).expect("bounded filter");
        self.columns.clear();
        self.columns.resize(stride, [0; 4]);
        for row in self.source.chunks_exact(stride).take(size) {
            for (sum, pixel) in self.columns.iter_mut().zip(row) {
                for ch in 0..4 {
                    sum[ch] += u32::from(pixel[ch]);
                }
            }
        }
        for y in 0..dst.height() {
            let mut sum = [0_u32; 4];
            for col in &self.columns[..size - 1] {
                for ch in 0..4 {
                    sum[ch] += col[ch];
                }
            }
            self.row.clear();
            for x in 0..dst.width() {
                for (total, channel) in sum.iter_mut().zip(self.columns[x + size - 1]) {
                    *total += channel;
                }
                self.row.push(filtered(sum, divisor, alpha_locked));
                for (total, channel) in sum.iter_mut().zip(self.columns[x]) {
                    *total -= channel;
                }
            }
            let start = y * stride;
            if y + 1 < dst.height() {
                for (x, col) in self.columns.iter_mut().enumerate() {
                    let old = self.source[start + x];
                    let next = self.source[start + size * stride + x];
                    for ch in 0..4 {
                        col[ch] = col[ch] - u32::from(old[ch]) + u32::from(next[ch]);
                    }
                }
            }
            self.source[start..start + dst.width()].copy_from_slice(&self.row);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn composite(
        &self,
        dab: BrushDab,
        dst: Rect,
        bounds: Rect,
        stride: usize,
        selection: Option<&SelectionMask>,
        alpha_locked: bool,
        original: Option<&[u8]>,
        tile: &mut Vec<u8>,
    ) -> bool {
        let mut changed = false;
        for y in bounds.top..bounds.bottom {
            let v = (y - dst.top).unsigned_abs();
            for x in bounds.left..bounds.right {
                let u = (x - dst.left).unsigned_abs();
                let sample = match self.operation {
                    PixelOperation::Blend(_, color) => color,
                    _ => self.source[v as usize * stride + u as usize],
                };
                let i = tile_index(x, y);
                let old = if tile.is_empty() {
                    original.map_or([0; 4], |bytes| bytes.as_chunks::<4>().0[i])
                } else {
                    tile.as_chunks::<4>().0[i]
                };
                if (old == sample && !matches!(self.operation, PixelOperation::Blend(..)))
                    || (alpha_locked && (old[3] == 0 || sample[3] == 0))
                {
                    continue;
                }
                let mask = selection.map_or(255, |mask| mask.coverage_signed(x, y));
                let strength =
                    coverage(dab, u, v) * dab.opacity * dab.flow * (f32::from(mask) / 255.0);
                if strength <= 0.0 {
                    continue;
                }
                let result = if let PixelOperation::Blend(mode, color) = self.operation {
                    let mut result = old;
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let opacity = (strength.clamp(0., 1.) * 65535.).round() as u16;
                    crate::compositing::blend_pixel(
                        &mut result,
                        &color,
                        opacity,
                        mode,
                        alpha_locked,
                    );
                    result
                } else {
                    mix(old, sample, strength, alpha_locked)
                };
                if result == old {
                    continue;
                }
                if tile.is_empty() {
                    if let Some(bytes) = original {
                        tile.extend_from_slice(bytes);
                    } else {
                        tile.resize(TILE_BYTE_LEN, 0);
                    }
                }
                tile.as_chunks_mut::<4>().0[i] = result;
                changed = true;
            }
        }
        changed
    }
}

// Normalize before quantization: rounding a very sparse kernel to alpha 1
// first would turn a locked mid-tone edge black or white.
#[allow(clippy::cast_possible_truncation)]
fn filtered(sum: [u32; 4], divisor: u32, alpha_locked: bool) -> Pixel {
    if !alpha_locked {
        return sum.map(|channel| ((channel + divisor / 2) / divisor) as u8);
    }
    let alpha = sum[3];
    if alpha == 0 {
        return [0; 4];
    }
    sum.map(|channel| ((channel * 255 + alpha / 2) / alpha).min(255) as u8)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn drag_source(dst: Rect, center: Point, previous: Point) -> (Rect, [u32; 4]) {
    let shift = [previous.x - center.x, previous.y - center.y];
    let [dx, dy] = shift.map(|delta| delta.floor() as i64);
    let [fx, fy] = shift.map(|delta| ((delta - delta.floor()) * 256.0).round() as u32);
    let rect = Rect {
        left: (i64::from(dst.left) + dx) as i32,
        top: (i64::from(dst.top) + dy) as i32,
        right: (i64::from(dst.right) + dx + 1) as i32,
        bottom: (i64::from(dst.bottom) + dy + 1) as i32,
    };
    (
        rect,
        [
            (256 - fx) * (256 - fy),
            fx * (256 - fy),
            (256 - fx) * fy,
            fx * fy,
        ],
    )
}

#[allow(clippy::cast_possible_truncation)]
fn coverage(dab: BrushDab, x: u32, y: u32) -> f32 {
    let radius = f64::from(dab.radius_px);
    if radius < 3.0 {
        return circle_coverage(dab.center, radius, dab.hardness, x, y);
    }
    let dx = f64::from(x) + 0.5 - dab.center.x;
    let dy = f64::from(y) + 0.5 - dab.center.y;
    let distance = (dx * dx + dy * dy).sqrt();
    let feather = radius * (1.0 - f64::from(dab.hardness));
    let t =
        ((radius + (1.0 - feather).max(0.0) * 0.5 - distance) / feather.max(1.0)).clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t)) as f32
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn mix(old: Pixel, sample: Pixel, strength: f32, alpha_locked: bool) -> Pixel {
    let scale = if alpha_locked {
        f32::from(old[3]) / f32::from(sample[3])
    } else {
        1.0
    };
    let mut result = old;
    for ch in 0..if alpha_locked { 3 } else { 4 } {
        let from = f32::from(old[ch]);
        let to = f32::from(sample[ch]) * scale;
        result[ch] = (from + (to - from) * strength).round() as u8;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYER: LayerId = LayerId(1);

    fn dab(x: f64) -> BrushDab {
        BrushDab {
            center: Point { x, y: 0.5 },
            radius_px: 4.0,
            opacity: 1.0,
            flow: 1.0,
            hardness: 1.0,
            grain: None,
        }
    }

    fn pixel(tiles: &Tiles, x: i32, y: i32) -> Pixel {
        tiles
            .get(&TileKey::from_pixel(LAYER, EDGE, x, y))
            .map_or([0; 4], |tile| tile.as_chunks::<4>().0[tile_index(x, y)])
    }

    fn seed(x: i32, value: Pixel) -> (TileKey, Vec<u8>) {
        let mut bytes = vec![0; TILE_BYTE_LEN];
        bytes.as_chunks_mut::<4>().0[tile_index(x, 0)] = value;
        (TileKey::from_pixel(LAYER, EDGE, x, 0), bytes)
    }

    #[test]
    fn wet_smudge_advects_once_per_dab_independent_of_signed_seams_and_batches() {
        let red = [90, 0, 0, 90];
        for seam in [0, EDGE] {
            let x = f64::from(seam);
            let dabs = [dab(x - 0.5), dab(x + 0.5), dab(x + 1.5)];
            let mut replay = Tiles::from([seed(seam - 1, red)]);
            let mut live = replay.clone();
            let mut stroke = WetStroke::new(BrushMode::Smudge).unwrap();
            for dab in dabs {
                stroke
                    .paint(LAYER, &[dab], false, None, |_| None, &mut live)
                    .unwrap();
            }
            WetStroke::new(BrushMode::Smudge)
                .unwrap()
                .paint(LAYER, &dabs, false, None, |_| None, &mut replay)
                .unwrap();
            assert_eq!(live, replay);
            assert_eq!(pixel(&live, seam + 1, 0), red);
            assert_eq!(pixel(&live, seam + 2, 0), [0; 4], "scan-order feedback");
            assert_eq!(pixel(&live, seam, 0), [0; 4]);
        }
    }

    #[test]
    fn wet_blur_reads_across_the_seam_without_bleeding_writes_outside_soft_selection() {
        let mut tiles = Tiles::from([seed(-1, [90, 0, 0, 90])]);
        let mask = SelectionMask::from_coverage_at([0, 0], [1, 1], &[128]).unwrap();
        WetStroke::new(BrushMode::Blur)
            .unwrap()
            .paint(LAYER, &[dab(0.5)], false, Some(&mask), |_| None, &mut tiles)
            .unwrap();
        assert_eq!(pixel(&tiles, -1, 0), [90, 0, 0, 90]);
        assert_eq!(pixel(&tiles, 0, 0), [5, 0, 0, 5]);
        assert_eq!(pixel(&tiles, 0, 1), [0; 4]);
    }

    #[test]
    fn wet_blur_does_not_blacken_isolated_alpha_locked_mixtures() {
        let original = [128, 72, 39, 255];
        let mut tiles = Tiles::from([seed(0, original)]);
        let tip = BrushDab {
            radius_px: 84.0,
            ..dab(0.5)
        };
        WetStroke::new(BrushMode::Blur)
            .unwrap()
            .paint(LAYER, &[tip], true, None, |_| None, &mut tiles)
            .unwrap();
        assert_eq!(pixel(&tiles, 0, 0), original);
    }

    #[test]
    fn wet_alpha_lock_cannot_expand_or_erode_translucent_edges() {
        for mode in [BrushMode::Smudge, BrushMode::Blur] {
            let mut tiles = Tiles::from([seed(-1, [90, 0, 0, 90]), seed(0, [0, 0, 60, 60])]);
            WetStroke::new(mode)
                .unwrap()
                .paint(
                    LAYER,
                    &[dab(-0.5), dab(0.5)],
                    true,
                    None,
                    |_| None,
                    &mut tiles,
                )
                .unwrap();
            assert!(pixel(&tiles, 0, 0)[0] > 0);
            assert_eq!(pixel(&tiles, -1, 0)[3], 90);
            assert_eq!(pixel(&tiles, 0, 0)[3], 60);
            assert_eq!(pixel(&tiles, 1, 0), [0; 4]);
            assert!(tiles.values().all(|tile| {
                tile.chunks_exact(4)
                    .all(|p| p[..3].iter().all(|&channel| channel <= p[3]))
            }));
        }
    }
}
