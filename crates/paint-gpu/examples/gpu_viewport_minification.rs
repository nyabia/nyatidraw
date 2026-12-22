//! Synthetic real-device acceptance: zooming out must not invent/remove fine ink
//! or mutate base artwork. No project files, window, or physical input are used.
//! Run: `cargo run -p nyatidraw-paint-gpu --example gpu_viewport_minification --release --locked`

use nyatidraw_api::{ContentRootId, GroupId, LayerBlendMode, LayerId};
use nyatidraw_document::{GroupNode, LayerNode, LayerTree, LayerTreeNode};
use nyatidraw_input::{Point, ViewportTransform};
use nyatidraw_paint_gpu::GpuCompositeScene;
use nyatidraw_tiles::{TILE_BYTE_LEN, TILE_EDGE, TileKey};

type ProbeResult<T> = Result<T, Box<dyn std::error::Error>>;
const PAGE: [u32; 2] = [1_025, 769];
const DISPLAY: [u32; 2] = [256, 192];
const LAYER: LayerId = LayerId(1);
const MAX_ERROR: f64 = 8.0;

#[derive(Clone, Copy, Debug)]
enum Pattern {
    Checker,
    FineLines,
    Grain,
}

impl Pattern {
    fn gray(self, x: u32, y: u32) -> u8 {
        match self {
            Self::Checker => {
                if (x + y).is_multiple_of(2) {
                    0
                } else {
                    255
                }
            }
            Self::FineLines => {
                if x.is_multiple_of(4) {
                    0
                } else {
                    255
                }
            }
            Self::Grain => {
                let permutation = ((x % 4 + (y % 4) * 4) * 7) % 16;
                u8::try_from(32 + permutation * 12).expect("bounded synthetic grain")
            }
        }
    }

    const fn mean(self) -> f64 {
        match self {
            Self::Checker => 127.5,
            Self::FineLines => 191.25,
            Self::Grain => 122.0,
        }
    }

    fn tile(self) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(TILE_BYTE_LEN);
        for y in 0..TILE_EDGE {
            for x in 0..TILE_EDGE {
                let gray = self.gray(x, y);
                pixels.extend_from_slice(&[gray, gray, gray, 255]);
            }
        }
        pixels
    }
}

fn main() -> ProbeResult<()> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("nyati-viewport-minification-probe"),
        ..Default::default()
    }))?;
    let keys: Vec<_> = (0..7)
        .flat_map(|y| {
            (-2..9).map(move |x| TileKey {
                layer: LAYER,
                mip: 0,
                x,
                y,
            })
        })
        .collect();
    let mut passed = true;
    for pattern in [Pattern::Checker, Pattern::FineLines, Pattern::Grain] {
        let source = pattern.tile();
        let mut scene =
            GpuCompositeScene::new(&device, &queue, PAGE, tree()?).map_err(debug_error)?;
        for key in &keys {
            scene
                .upload_closed_tile(*key, &source)
                .map_err(debug_error)?;
        }
        let all_tiles = ViewportTransform {
            physical_size: [1_408, 896],
            pan: Point { x: 256.0, y: 0.0 },
            ..viewport(1.0, 0.0, Point::default(), false)
        };
        scene.render_viewport(all_tiles).map_err(debug_error)?;
        require_base_pixels(&scene, &keys, &source)?;
        require_unscaled_pixels(&mut scene, pattern)?;
        for (zoom, rotation, offset) in [
            (0.25, 0.0, Point::default()),
            (0.125, 0.0, Point::default()),
            (0.19, 0.0, Point { x: 0.37, y: -0.21 }),
            (0.19, 0.31, Point { x: -0.43, y: 0.29 }),
        ] {
            for sparse in [false, true] {
                let view = viewport(zoom, rotation, offset, sparse);
                scene.render_viewport(view).map_err(debug_error)?;
                let pixels = scene
                    .readback_display()
                    .map_err(debug_error)?
                    .ok_or("missing display")?
                    .pixels;
                passed &= report_quality(&pixels, view, pattern, sparse)?;
            }
        }
        require_base_pixels(&scene, &keys, &source)?;
    }
    require_hidden_update(&device, &queue)?;
    require_premultiplied_edges(&device, &queue)?;
    require_odd_page_tail(&device, &queue)?;
    require_fractional_coverage(&device, &queue)?;
    require_small_pages(&device, &queue)?;
    println!(
        "{{\"event\":\"gpu_viewport_minification\",\"adapter\":{:?},\"backend\":\"{:?}\",\"os\":{:?},\"release_profile\":{},\"base_tiles_unchanged\":true,\"unscaled_exact\":true,\"hidden_update\":true,\"premultiplied_edges\":true,\"odd_page_tail\":true,\"pass\":{passed}}}",
        info.name,
        info.backend,
        std::env::consts::OS,
        !cfg!(debug_assertions),
    );
    if !passed {
        return Err("minification changed the apparent coverage of synthetic fine ink".into());
    }
    Ok(())
}

fn require_fractional_coverage(device: &wgpu::Device, queue: &wgpu::Queue) -> ProbeResult<()> {
    const SIZE: u32 = 1024;
    let mut diagonal = vec![255_u8; usize::try_from(SIZE * SIZE * 4)?];
    for y in 0..SIZE {
        for x in 0..SIZE {
            if ((f64::from(y) + 0.5) - (0.31 * (f64::from(x) + 0.5) + 280.0)).abs() < 2.0 {
                let index = usize::try_from((y * SIZE + x) * 4)?;
                diagonal[index..index + 3].fill(0);
            }
        }
    }
    for (label, source) in [
        ("checker", vec![0; diagonal.len()]),
        ("white_ink", diagonal),
    ] {
        let mut scene =
            GpuCompositeScene::new(device, queue, [SIZE; 2], tree()?).map_err(debug_error)?;
        scene
            .upload_layer_rgba8(LAYER, &source)
            .map_err(debug_error)?;
        for phase in [0.0, 0.37, 0.73] {
            let view = ViewportTransform {
                pan: Point {
                    x: 128.0 - 512.0 * 0.1 + phase,
                    y: 96.0 - 512.0 * 0.1 + phase * 0.61,
                },
                ..viewport(0.1, 0.0, Point::default(), false)
            };
            scene.render_viewport(view).map_err(debug_error)?;
            let pixels = scene
                .readback_display()
                .map_err(debug_error)?
                .ok_or("missing display")?
                .pixels;
            let footprint = view.zoom.recip();
            let inverse_area = (footprint * footprint).recip();
            let (mut error, mut count) = (0.0, 0_u32);
            for y in 50..140 {
                let y0 = (f64::from(y) - view.pan.y) / view.zoom;
                let y1 = y0 + footprint;
                if y0 < 0.0 || y1 >= f64::from(SIZE) {
                    continue;
                }
                let rows = source_cell_range(SIZE, y0, y1);
                for x in 80..175 {
                    let x0 = (f64::from(x) - view.pan.x) / view.zoom;
                    let x1 = x0 + footprint;
                    if x0 < 0.0 || x1 >= f64::from(SIZE) {
                        continue;
                    }
                    let (mut expected, mut coverage) = (0.0, 0.0);
                    let columns = source_cell_range(SIZE, x0, x1);
                    for sy in rows.clone() {
                        let cell_y = f64::from(sy);
                        let overlap_y = (y1.min(cell_y + 1.0) - y0.max(cell_y)).max(0.0);
                        for sx in columns.clone() {
                            let cell_x = f64::from(sx);
                            let overlap_x = (x1.min(cell_x + 1.0) - x0.max(cell_x)).max(0.0);
                            let area = overlap_x * overlap_y * inverse_area;
                            let index = usize::try_from((sy * SIZE + sx) * 4)?;
                            let checker = if (sx / 16 + sy / 16).is_multiple_of(2) {
                                0.72
                            } else {
                                0.58
                            };
                            expected += area
                                * (f64::from(source[index])
                                    + checker * f64::from(255 - source[index + 3]));
                            coverage += area * f64::from(255 - source[index]) / 255.0;
                        }
                    }
                    if label == "checker" || coverage > 0.01 {
                        let index = usize::try_from((y * DISPLAY[0] + x) * 4)?;
                        error += (f64::from(pixels[index]) - expected).abs();
                        count += 1;
                    }
                }
            }
            if count == 0 {
                return Err(format!("{label} phase {phase}: no sampled pixels").into());
            }
            let mean = error / f64::from(count);
            println!(
                "{{\"event\":\"fractional_coverage\",\"case\":\"{label}\",\"phase\":{phase},\"pixels\":{count},\"mean_error\":{mean:.3}}}"
            );
            let limit = if label == "checker" { 1.0 } else { 15.0 };
            if mean > limit {
                return Err(
                    format!("{label} phase {phase}: mean error {mean:.3} exceeds {limit}").into(),
                );
            }
        }
    }
    Ok(())
}

fn source_cell_range(size: u32, start: f64, end: f64) -> std::ops::Range<u32> {
    // Search bounded integer edges; every u32 converts exactly to f64.
    let edge_index = |edge| {
        let (mut low, mut high) = (0, size);
        while low < high {
            let mid = u32::midpoint(low, high);
            if f64::from(mid) < edge {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low
    };
    edge_index(start.floor())..edge_index(end.ceil())
}

fn require_small_pages(device: &wgpu::Device, queue: &wgpu::Queue) -> ProbeResult<()> {
    let color = [37, 91, 173, 255];
    for size in [[1, 512], [512, 1], [1, 1], [3, 5]] {
        let mut scene =
            GpuCompositeScene::new(device, queue, size, tree()?).map_err(debug_error)?;
        scene
            .upload_layer_rgba8(LAYER, &color.repeat((size[0] * size[1]) as usize))
            .map_err(debug_error)?;
        for zoom in [0.1, 0.01] {
            require_rgba(
                render_center(
                    &mut scene,
                    zoom,
                    Point {
                        x: f64::from(size[0]) * 0.5,
                        y: f64::from(size[1]) * 0.5,
                    },
                )?,
                color,
                2,
                "minified small page must retain constant opaque ink",
            )?;
            let center = Point {
                x: f64::from(size[0]) * 0.5,
                y: f64::from(size[1]) * 0.5,
            };
            for rotation in [
                std::f64::consts::FRAC_PI_2,
                3.0 * std::f64::consts::FRAC_PI_2,
            ] {
                let (sin, cos) = rotation.sin_cos();
                let view = ViewportTransform {
                    pan: Point {
                        x: 128.5 - zoom * (cos * center.x - sin * center.y),
                        y: 96.5 - zoom * (sin * center.x + cos * center.y),
                    },
                    ..viewport(zoom, rotation, Point::default(), false)
                };
                scene.render_viewport(view).map_err(debug_error)?;
                let pixels = scene
                    .readback_display()
                    .map_err(debug_error)?
                    .ok_or("missing display")?
                    .pixels;
                let index = ((96 * DISPLAY[0] + 128) * 4) as usize;
                require_rgba(
                    pixels[index..index + 4].try_into()?,
                    color,
                    2,
                    "rotated small page must retain constant opaque ink",
                )?;
            }
        }
    }
    println!("{{\"event\":\"minification_small_pages\",\"pass\":true}}");
    Ok(())
}

fn require_unscaled_pixels(scene: &mut GpuCompositeScene, pattern: Pattern) -> ProbeResult<()> {
    for zoom in [1.0, 3.0] {
        for (x, y) in [(257, 385), (262, 389), (271, 394)] {
            let point = Point {
                x: f64::from(x) + 0.5,
                y: f64::from(y) + 0.5,
            };
            let gray = pattern.gray(x, y);
            require_rgba(
                render_center(scene, zoom, point)?,
                [gray, gray, gray, 255],
                0,
                "1:1/enlargement must retain the exact source pixel",
            )?;
        }
    }
    Ok(())
}

fn require_hidden_update(device: &wgpu::Device, queue: &wgpu::Queue) -> ProbeResult<()> {
    let old_color = [17, 91, 33, 255];
    let new_color = [193, 29, 11, 255];
    let mut scene = solid_scene(device, queue, old_color)?;
    require_rgba(
        render_center(&mut scene, 2.0, Point { x: 64.5, y: 64.5 })?,
        old_color,
        0,
        "initial visible page tile",
    )?;
    let key = TileKey {
        layer: LAYER,
        mip: 0,
        x: 6,
        y: 4,
    };
    let source = new_color.repeat(TILE_BYTE_LEN / 4);
    scene
        .upload_closed_tile(key, &source)
        .map_err(debug_error)?;
    for zoom in [0.125, 0.25] {
        require_rgba(
            render_center(&mut scene, zoom, Point { x: 832.0, y: 576.0 })?,
            new_color,
            2,
            "hidden edit must invalidate the root and every display mip",
        )?;
    }
    require_rgba(
        render_center(&mut scene, 1.0, Point { x: 64.5, y: 64.5 })?,
        old_color,
        0,
        "hidden edit must not change unrelated source pixels",
    )?;
    require_base_pixels(&scene, &[key], &source)?;
    println!("{{\"event\":\"minification_hidden_update\",\"pass\":true}}");
    Ok(())
}

fn require_premultiplied_edges(device: &wgpu::Device, queue: &wgpu::Queue) -> ProbeResult<()> {
    let mut scene = solid_scene(device, queue, [0; 4])?;
    let mut source = Vec::with_capacity(TILE_BYTE_LEN);
    for _ in 0..TILE_EDGE {
        for x in 0..TILE_EDGE {
            source.extend_from_slice(if x % 4 < 2 {
                &[128, 0, 0, 128]
            } else {
                &[0; 4]
            });
        }
    }
    let key = TileKey {
        layer: LAYER,
        mip: 0,
        x: 3,
        y: 3,
    };
    scene
        .upload_closed_tile(key, &source)
        .map_err(debug_error)?;
    for zoom in [0.25, 0.125, 0.19] {
        for point in [Point { x: 424.0, y: 424.0 }, Point { x: 440.0, y: 424.0 }] {
            require_rgba(
                render_center(&mut scene, zoom, point)?,
                over_checker([64, 0, 0, 64], point, zoom),
                3,
                "transparent red edges must average premultiplied color and alpha together",
            )?;
        }
    }
    require_base_pixels(&scene, &[key], &source)?;
    println!("{{\"event\":\"minification_premultiplied_edges\",\"pass\":true}}");
    Ok(())
}

fn require_odd_page_tail(device: &wgpu::Device, queue: &wgpu::Queue) -> ProbeResult<()> {
    let source = [37, 61, 89, 128];
    let mut scene = solid_scene(device, queue, source)?;
    for zoom in [1.0, 0.25, 0.125, 0.19] {
        for point in [
            Point {
                x: 1_024.5,
                y: 384.5,
            },
            Point { x: 512.5, y: 768.5 },
            Point {
                x: 1_024.5,
                y: 768.5,
            },
        ] {
            require_rgba(
                render_center(&mut scene, zoom, point)?,
                over_checker(source, point, zoom),
                2,
                "odd final row/column must keep constant premultiplied coverage",
            )?;
        }
    }
    println!("{{\"event\":\"minification_odd_page_tail\",\"pass\":true}}");
    Ok(())
}

fn solid_scene(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    color: [u8; 4],
) -> ProbeResult<GpuCompositeScene> {
    let mut scene = GpuCompositeScene::new(device, queue, PAGE, tree()?).map_err(debug_error)?;
    let count = usize::try_from(PAGE[0] * PAGE[1])?;
    scene
        .upload_layer_rgba8(LAYER, &color.repeat(count))
        .map_err(debug_error)?;
    Ok(scene)
}

fn render_center(scene: &mut GpuCompositeScene, zoom: f64, point: Point) -> ProbeResult<[u8; 4]> {
    let view = ViewportTransform {
        pan: Point {
            x: 128.5 - point.x * zoom,
            y: 96.5 - point.y * zoom,
        },
        ..viewport(zoom, 0.0, Point::default(), false)
    };
    scene.render_viewport(view).map_err(debug_error)?;
    let readback = scene
        .readback_display()
        .map_err(debug_error)?
        .ok_or("missing display")?;
    let index = usize::try_from((96 * DISPLAY[0] + 128) * 4)?;
    Ok(readback.pixels[index..index + 4].try_into()?)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn over_checker(source: [u8; 4], point: Point, zoom: f64) -> [u8; 4] {
    let light = if zoom >= 1.0 {
        if ((point.x / 16.0).floor() + (point.y / 16.0).floor()).rem_euclid(2.0) < 1.0 {
            1.0
        } else {
            0.0
        }
    } else {
        let integral = |x: f64| {
            let cell = x / 16.0;
            let pair = (cell / 2.0).floor();
            16.0 * (pair + (cell - 2.0 * pair).min(1.0))
        };
        let half = 0.5 / zoom;
        let x = (integral(point.x + half) - integral(point.x - half)) * zoom;
        let y = (integral(point.y + half) - integral(point.y - half)) * zoom;
        x * y + (1.0 - x) * (1.0 - y)
    };
    let backdrop = 0.58 + 0.14 * light;
    let mut result = [255; 4];
    for channel in 0..3 {
        result[channel] =
            (f64::from(source[channel]) + backdrop * f64::from(255 - source[3])).round() as u8;
    }
    result
}

fn require_rgba(actual: [u8; 4], expected: [u8; 4], tolerance: u8, label: &str) -> ProbeResult<()> {
    if actual
        .into_iter()
        .zip(expected)
        .any(|(actual, expected)| actual.abs_diff(expected) > tolerance)
    {
        return Err(format!("{label}: expected {expected:?}, got {actual:?}").into());
    }
    Ok(())
}

fn require_base_pixels(
    scene: &GpuCompositeScene,
    keys: &[TileKey],
    source: &[u8],
) -> ProbeResult<()> {
    for key in keys {
        let actual = scene
            .readback_resident_raster_tile(*key)
            .map_err(debug_error)?
            .ok_or_else(|| format!("missing authoritative base tile {key:?}"))?;
        if actual.pixels != source {
            return Err(format!("base artwork changed at {key:?}").into());
        }
    }
    Ok(())
}

fn viewport(zoom: f64, rotation: f64, offset: Point, sparse: bool) -> ViewportTransform {
    let anchor = Point {
        x: if sparse { -128.0 } else { 512.0 },
        y: 384.0,
    };
    let (sin, cos) = rotation.sin_cos();
    ViewportTransform {
        revision: 1,
        window_origin_physical: Point::default(),
        physical_size: DISPLAY,
        dpi_scale: 1.0,
        pan: Point {
            x: f64::from(DISPLAY[0]) / 2.0 - zoom * (cos * anchor.x - sin * anchor.y) + offset.x,
            y: f64::from(DISPLAY[1]) / 2.0 - zoom * (sin * anchor.x + cos * anchor.y) + offset.y,
        },
        zoom,
        rotation_radians: rotation,
        mirrored_horizontal: false,
    }
}

fn report_quality(
    pixels: &[u8],
    view: ViewportTransform,
    pattern: Pattern,
    sparse: bool,
) -> ProbeResult<bool> {
    let mut count = 0_u32;
    let mut sum = 0.0_f64;
    let mut max_error = 0.0_f64;
    let mut seam_max_error = 0.0_f64;
    let mut seam_count = 0_u32;
    for y in 0..DISPLAY[1] {
        for x in 0..DISPLAY[0] {
            let point = view
                .window_to_document(Point {
                    x: f64::from(x) + 0.5,
                    y: f64::from(y) + 0.5,
                })
                .ok_or("invalid synthetic viewport")?;
            let inside = if sparse {
                point.x > -240.0 && point.x < -16.0
            } else {
                point.x > 16.0 && point.x < f64::from(PAGE[0]) - 16.0
            };
            if !inside || point.y <= 16.0 || point.y >= f64::from(PAGE[1]) - 16.0 {
                continue;
            }
            let index = usize::try_from((y * DISPLAY[0] + x) * 4)?;
            let error = pixels[index..index + 3]
                .iter()
                .map(|channel| (f64::from(*channel) - pattern.mean()).abs())
                .fold(0.0_f64, f64::max);
            if pixels[index + 3] != 255 {
                return Err("opaque synthetic display lost alpha".into());
            }
            count += 1;
            sum += error;
            max_error = max_error.max(error);
            if sparse && (point.x + 128.0).abs() <= 8.0 {
                seam_count += 1;
                seam_max_error = seam_max_error.max(error);
            }
        }
    }
    if count < 64 || (sparse && seam_count == 0) {
        return Err("synthetic viewport did not cover the required artwork/seam".into());
    }
    let passed = max_error <= MAX_ERROR;
    println!(
        "{{\"event\":\"minification_case\",\"pattern\":\"{pattern:?}\",\"sparse\":{sparse},\"zoom\":{},\"rotation\":{},\"pixels\":{count},\"mean_error\":{:.3},\"max_error\":{max_error:.3},\"seam_pixels\":{seam_count},\"seam_max_error\":{seam_max_error:.3},\"pass\":{passed}}}",
        view.zoom,
        view.rotation_radians,
        sum / f64::from(count),
    );
    Ok(passed)
}

fn tree() -> ProbeResult<LayerTree> {
    LayerTree::new(GroupNode {
        id: GroupId(1),
        name: "Synthetic root".into(),
        visible: true,
        opacity_u16: u16::MAX,
        clip_to_below: false,
        blend_mode: LayerBlendMode::Normal,
        children: vec![LayerTreeNode::Raster(LayerNode {
            mask: None,
            id: LAYER,
            name: "Synthetic ink".into(),
            visible: true,
            locked: false,
            reference: false,
            opacity_u16: u16::MAX,
            content_root: ContentRootId(0),
            alpha_locked: false,
            clip_to_below: false,
            blend_mode: LayerBlendMode::Normal,
            color_effect: None,
        })],
    })
    .map_err(|error| debug_error(error).into())
}

fn debug_error(error: impl std::fmt::Debug) -> std::io::Error {
    std::io::Error::other(format!("{error:?}"))
}
