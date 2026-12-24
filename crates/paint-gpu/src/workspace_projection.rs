use super::{
    BTreeSet, Point, TILE_EDGE, TileCoordinate, ViewportTransform, tile_coordinate_from_document,
};

/// Validity of the screen-space sum is independent of residency in the tile atlas.
pub(super) struct Projection {
    view: ViewportTransform,
    damage: Option<Bounds>,
}

impl Projection {
    pub(super) fn clean(view: ViewportTransform) -> Self {
        Self { view, damage: None }
    }

    pub(super) fn invalidate(&mut self, tile: TileCoordinate) {
        let edge = f64::from(TILE_EDGE);
        let origin = Point {
            x: f64::from(tile.x) * edge,
            y: f64::from(tile.y) * edge,
        };
        let bounds = self.damage.get_or_insert(Bounds::at(origin));
        bounds.include(origin);
        bounds.include(Point {
            x: origin.x + edge,
            y: origin.y + edge,
        });
    }

    pub(super) fn repaint(&self, view: ViewportTransform) -> Option<Scissor> {
        if self.view
            != (ViewportTransform {
                revision: self.view.revision,
                ..view
            })
        {
            return Some(Scissor::full(view));
        }
        let damage = self.damage?;
        let origin = view.window_origin_physical;
        let Some(rect) = damage.with_filter_support(view).map_corners(|p| {
            let window = view.document_to_window(p)?;
            Some(Point {
                x: window.x - origin.x,
                y: window.y - origin.y,
            })
        }) else {
            return Some(Scissor::full(view));
        };
        Scissor::clipped(rect, view.physical_size)
    }
}

#[derive(Clone, Copy)]
struct Bounds {
    min: Point,
    max: Point,
}

impl Bounds {
    fn at(p: Point) -> Self {
        Self { min: p, max: p }
    }

    fn include(&mut self, point: Point) {
        self.min.x = self.min.x.min(point.x);
        self.min.y = self.min.y.min(point.y);
        self.max.x = self.max.x.max(point.x);
        self.max.y = self.max.y.max(point.y);
    }

    fn map_corners(self, map: impl Fn(Point) -> Option<Point>) -> Option<Self> {
        let mut result = Self::at(map(self.min)?);
        result.include(map(self.max)?);
        result.include(map(Point {
            x: self.min.x,
            y: self.max.y,
        })?);
        result.include(map(Point {
            x: self.max.x,
            y: self.min.y,
        })?);
        Some(result)
    }

    fn with_filter_support(self, view: ViewportTransform) -> Self {
        // workspace_tiles.wgsl can spread a coarse cell by 1.5 times its
        // support (< 2 footprints). Include f32 rounding at distant origins.
        let footprint = 1.0 / (view.zoom * view.dpi_scale);
        let magnitude = self
            .min
            .x
            .abs()
            .max(self.max.x.abs())
            .max(self.min.y.abs())
            .max(self.max.y.abs());
        let pad = footprint * 3.0 + magnitude * 0.000_001;
        Self {
            min: Point {
                x: self.min.x - pad,
                y: self.min.y - pad,
            },
            max: Point {
                x: self.max.x + pad,
                y: self.max.y + pad,
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Scissor {
    start: [u32; 2],
    end: [u32; 2],
}

impl Scissor {
    pub(super) fn full(view: ViewportTransform) -> Self {
        Self {
            start: [0, 0],
            end: view.physical_size,
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn clipped(bounds: Bounds, size: [u32; 2]) -> Option<Self> {
        let start = [bounds.min.x.floor() as u32, bounds.min.y.floor() as u32];
        let end = [
            (bounds.max.x.ceil() as u32).min(size[0]),
            (bounds.max.y.ceil() as u32).min(size[1]),
        ];
        (start[0] < end[0] && start[1] < end[1]).then_some(Self { start, end })
    }

    pub(super) fn apply(self, pass: &mut wgpu::RenderPass<'_>) {
        let [x, y] = self.start;
        pass.set_scissor_rect(x, y, self.end[0] - x, self.end[1] - y);
    }

    pub(super) fn visible_tiles(
        self,
        view: ViewportTransform,
        tiles: &BTreeSet<TileCoordinate>,
        previews: impl IntoIterator<Item = TileCoordinate>,
    ) -> Vec<TileCoordinate> {
        let origin = view.window_origin_physical;
        let window = |[x, y]: [u32; 2]| Point {
            x: origin.x + f64::from(x),
            y: origin.y + f64::from(y),
        };
        let screen = Bounds {
            min: window(self.start),
            max: window(self.end),
        };
        let previews = previews.into_iter().filter(|tile| !tiles.contains(tile));
        let Some(document) = screen.map_corners(|p| view.window_to_document(p)) else {
            return tiles.iter().copied().chain(previews).collect();
        };
        let visible = document.with_filter_support(view);
        let range =
            |min, max| tile_coordinate_from_document(min)..=tile_coordinate_from_document(max);
        let x = range(visible.min.x, visible.max.x);
        let y = range(visible.min.y, visible.max.y);
        let first = TileCoordinate {
            mip: 0,
            x: *x.start(),
            y: *y.start(),
        };
        let last = TileCoordinate {
            mip: 0,
            x: *x.end(),
            y: *y.end(),
        };
        tiles
            .range(first..=last)
            .copied()
            .chain(previews)
            .filter(|tile| tile.mip == 0 && x.contains(&tile.x) && y.contains(&tile.y))
            .collect()
    }
}
