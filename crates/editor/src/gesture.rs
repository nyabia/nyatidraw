//! Bounded gesture capture. Only a completed gesture becomes a command.
use nyatidraw_api::{DrawingTool, EditCommand, EditSettings, RasterTransform};
use nyatidraw_input::{PointerPhase, StylusSample};

const MAX_VERTICES: usize = 4096;

pub struct EditGesture {
    tool: DrawingTool,
    settings: EditSettings,
    color: [u8; 4],
    background_color: [u8; 4],
    has_selection: bool,
    viewport_revision: u64,
    start: [i32; 2],
    vertices: Vec<[i32; 2]>,
    error: Option<&'static str>,
}

impl EditGesture {
    #[must_use]
    pub fn begin(
        tool: DrawingTool,
        settings: EditSettings,
        color: [u8; 4],
        has_selection: bool,
        sample: StylusSample,
    ) -> Self {
        Self::begin_with_colors(tool, settings, [color, [0; 4]], has_selection, sample)
    }

    #[must_use]
    pub fn begin_with_colors(
        tool: DrawingTool,
        settings: EditSettings,
        colors: [[u8; 4]; 2],
        has_selection: bool,
        sample: StylusSample,
    ) -> Self {
        let point = document_pixel(sample);
        let start = point.unwrap_or([0; 2]);
        Self {
            tool,
            settings,
            color: colors[0],
            background_color: colors[1],
            has_selection,
            viewport_revision: sample.viewport_revision,
            start,
            vertices: match tool {
                DrawingTool::Lasso => vec![start],
                DrawingTool::RectangleSelection => rectangle_vertices(start, start),
                DrawingTool::Gradient | DrawingTool::MoveSelection | DrawingTool::MoveArtwork => {
                    vec![start, start]
                }
                _ => Vec::new(),
            },
            error: point
                .is_none()
                .then_some("선택 좌표가 허용 범위를 벗어났습니다."),
        }
    }

    pub fn push(&mut self, sample: StylusSample) {
        if self.error.is_some() {
            return;
        }
        if sample.viewport_revision != self.viewport_revision {
            self.error = Some("화면 이동으로 선택 제스처가 취소됐습니다.");
            return;
        }
        let Some(point) = document_pixel(sample) else {
            self.error = Some("선택 좌표가 허용 범위를 벗어났습니다.");
            return;
        };
        if self.tool == DrawingTool::Lasso && self.vertices.last() != Some(&point) {
            if self.vertices.len() == MAX_VERTICES {
                self.error = Some("올가미 점이 4096개를 초과해 적용하지 않았습니다.");
            } else {
                self.vertices.push(point);
            }
        }
        if self.tool == DrawingTool::RectangleSelection {
            self.vertices = rectangle_vertices(self.start, point);
        }
        if matches!(
            self.tool,
            DrawingTool::Gradient | DrawingTool::MoveSelection | DrawingTool::MoveArtwork
        ) {
            self.vertices[1] = point;
        }
    }

    #[must_use]
    pub fn preview(&self) -> (&[[i32; 2]], bool) {
        if self.error.is_some() {
            return (&[], false);
        }
        (
            &self.vertices,
            matches!(
                self.tool,
                DrawingTool::Lasso | DrawingTool::RectangleSelection
            ) && self.vertices.len() > 2,
        )
    }

    #[must_use]
    pub fn picker_point(&self, sample: StylusSample) -> Option<[i32; 2]> {
        (self.tool == DrawingTool::Eyedropper
            && self.error.is_none()
            && sample.viewport_revision == self.viewport_revision)
            .then(|| document_pixel(sample))
            .flatten()
    }

    /// # Errors
    /// Rejects cancelled, discontinuous, out-of-range or incomplete gestures.
    pub fn finish(mut self, sample: StylusSample) -> Result<EditCommand, String> {
        if sample.phase != PointerPhase::End {
            return Err("선택 제스처가 취소됐습니다.".into());
        }
        self.push(sample);
        if let Some(error) = self.error {
            return Err(error.into());
        }
        let end = document_pixel(sample).ok_or("선택 끝점이 유효하지 않습니다.")?;
        Ok(match self.tool {
            DrawingTool::Eyedropper => EditCommand::PickColor {
                point: end,
                source: self.settings.source,
            },
            DrawingTool::Wand
                if self.settings.selection_mode != nyatidraw_api::SelectionMode::Replace =>
            {
                EditCommand::CombineWand {
                    seed: self.start,
                    tolerance: self.settings.tolerance,
                    source: self.settings.source,
                    mode: self.settings.selection_mode,
                }
            }
            DrawingTool::Wand => EditCommand::SelectWand {
                seed: self.start,
                tolerance: self.settings.tolerance,
                source: self.settings.source,
            },
            DrawingTool::Lasso if self.vertices.len() == 1 => EditCommand::ClearSelection,
            DrawingTool::Lasso | DrawingTool::RectangleSelection if self.vertices.len() >= 3 => {
                if self.settings.selection_mode == nyatidraw_api::SelectionMode::Replace {
                    EditCommand::SelectLasso {
                        vertices: self.vertices,
                    }
                } else {
                    EditCommand::CombineLasso {
                        vertices: self.vertices,
                        mode: self.settings.selection_mode,
                    }
                }
            }
            DrawingTool::MoveArtwork | DrawingTool::MoveSelection => {
                if self.tool == DrawingTool::MoveSelection && !self.has_selection {
                    return Err("먼저 이동할 영역을 선택하세요.".into());
                }
                let offset = [
                    end[0].checked_sub(self.start[0]),
                    end[1].checked_sub(self.start[1]),
                ];
                let [Some(x), Some(y)] = offset else {
                    return Err("선택 이동 거리가 허용 범위를 벗어났습니다.".into());
                };
                if x == 0 && y == 0 {
                    return Err("이동하지 않았습니다. 선택 영역을 유지합니다.".into());
                }
                if self.tool == DrawingTool::MoveArtwork {
                    EditCommand::MoveArtwork { offset: [x, y] }
                } else {
                    EditCommand::Transform(RasterTransform {
                        offset: [x, y],
                        ..RasterTransform::default()
                    })
                }
            }
            DrawingTool::Fill => EditCommand::FloodFillAdvanced {
                seed: self.start,
                tolerance: self.settings.fill_tolerance,
                source: self.settings.fill_source,
                color: self.color,
                settings: self.settings.fill,
            },
            DrawingTool::Gradient if self.start != end => EditCommand::GradientSelection {
                start: self.start,
                end,
                start_color: self.color,
                end_color: match self.settings.gradient_mode {
                    nyatidraw_api::GradientMode::ForegroundToTransparent => [0; 4],
                    nyatidraw_api::GradientMode::ForegroundToBackground => self.background_color,
                },
            },
            DrawingTool::Gradient => {
                return Err("서로 다른 두 점을 연결하세요.".into());
            }
            _ => return Err("올가미는 서로 다른 점 세 개 이상이 필요합니다.".into()),
        })
    }
}

// Pixel-inclusive drag endpoints become a half-open polygon of pixel edges.
// document_pixel excludes i32::MAX, so the upper edge cannot overflow.
fn rectangle_vertices(start: [i32; 2], end: [i32; 2]) -> Vec<[i32; 2]> {
    let left = start[0].min(end[0]);
    let top = start[1].min(end[1]);
    let right = start[0].max(end[0]) + 1;
    let bottom = start[1].max(end[1]) + 1;
    vec![[left, top], [right, top], [right, bottom], [left, bottom]]
}

#[allow(clippy::cast_possible_truncation)]
fn document_pixel(sample: StylusSample) -> Option<[i32; 2]> {
    let point = sample.position_document;
    [point.x, point.y]
        .iter()
        .all(|value| {
            value.is_finite() && *value >= f64::from(i32::MIN) && *value < f64::from(i32::MAX)
        })
        .then(|| [point.x.floor() as i32, point.y.floor() as i32])
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyatidraw_api::EditSource;
    use nyatidraw_input::{PenButtons, Point};

    #[test]
    fn fill_and_wand_keep_independent_reference_and_tolerance() {
        // Product risk: changing fill controls must not change wand selection,
        // and the wrong reference can flood outside the intended artwork.
        let sample = |phase| StylusSample {
            sequence: 1,
            timestamp_ns: 1,
            device_id: 1,
            position_document: Point { x: 3.0, y: 4.0 },
            pressure: 1.0,
            phase,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons(0),
            eraser: false,
            viewport_revision: 1,
        };
        assert!(matches!(
            EditGesture::begin(
                DrawingTool::Fill,
                EditSettings::default(),
                [255; 4],
                false,
                sample(PointerPhase::Begin),
            )
            .finish(sample(PointerPhase::End)),
            Ok(EditCommand::FloodFillAdvanced {
                source: EditSource::AllVisible,
                tolerance: 16,
                ..
            })
        ));
        let settings = EditSettings {
            source: EditSource::ActiveLayer,
            tolerance: 0,
            fill_source: EditSource::ReferenceLayers,
            fill_tolerance: 31,
            ..EditSettings::default()
        };
        for (tool, expected_source, expected_tolerance) in [
            (DrawingTool::Fill, EditSource::ReferenceLayers, 31),
            (DrawingTool::Wand, EditSource::ActiveLayer, 0),
        ] {
            let command =
                EditGesture::begin(tool, settings, [255; 4], false, sample(PointerPhase::Begin))
                    .finish(sample(PointerPhase::End))
                    .unwrap();
            let (EditCommand::FloodFillAdvanced {
                source, tolerance, ..
            }
            | EditCommand::SelectWand {
                source, tolerance, ..
            }) = command
            else {
                panic!("unexpected edit command");
            };
            assert_eq!((source, tolerance), (expected_source, expected_tolerance));
        }
    }

    #[test]
    fn rectangle_edges_and_move_rejection_preserve_exact_selected_pixels() {
        // Product risk: reversed drags or missing selection must not select an
        // extra row, overflow coordinates, or move the entire active layer.
        let sample = |point: [i32; 2], phase| StylusSample {
            sequence: 1,
            timestamp_ns: 1,
            device_id: 1,
            phase,
            position_document: Point {
                x: f64::from(point[0]),
                y: f64::from(point[1]),
            },
            pressure: 1.0,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons(0),
            eraser: false,
            viewport_revision: 1,
        };
        let canvas = nyatidraw_api::CanvasSpec {
            width_px: 8,
            height_px: 8,
            pixels_per_inch: 96,
        };
        for (start, end, bounds) in [
            ([1, 2], [3, 4], [1, 2, 3, 3]),
            ([3, 4], [1, 2], [1, 2, 3, 3]),
            ([1, 4], [3, 2], [1, 2, 3, 3]),
            ([3, 2], [1, 4], [1, 2, 3, 3]),
            ([3, 3], [3, 3], [3, 3, 1, 1]),
            ([-2, -2], [1, 1], [0, 0, 2, 2]),
        ] {
            let mut gesture = EditGesture::begin(
                DrawingTool::RectangleSelection,
                EditSettings::default(),
                [0; 4],
                false,
                sample(start, PointerPhase::Begin),
            );
            gesture.push(sample(end, PointerPhase::Move));
            assert!(gesture.preview().1);
            assert_eq!(gesture.preview().0.len(), 4);
            let EditCommand::SelectLasso { vertices } =
                gesture.finish(sample(end, PointerPhase::End)).unwrap()
            else {
                panic!("rectangle uses the shared polygon selection engine");
            };
            let mask = nyatidraw_paint_cpu::lasso_selection(
                canvas,
                &vertices,
                nyatidraw_paint_cpu::EditLimits::default(),
            )
            .unwrap();
            assert_eq!(mask.bounds(), Some(bounds));
            assert_eq!(mask.selected_pixels(), u64::from(bounds[2] * bounds[3]));
        }
        for (has_selection, phase, revision, end, accepted) in [
            (true, PointerPhase::End, 1, [5, -2], true),
            (false, PointerPhase::End, 1, [5, -2], false),
            (true, PointerPhase::Cancel, 1, [5, -2], false),
            (true, PointerPhase::End, 2, [5, -2], false),
            (true, PointerPhase::End, 1, [1, 1], false),
            (true, PointerPhase::End, 1, [i32::MIN, 1], false),
        ] {
            let gesture = EditGesture::begin(
                DrawingTool::MoveSelection,
                EditSettings::default(),
                [0; 4],
                has_selection,
                sample([1, 1], PointerPhase::Begin),
            );
            let mut end = sample(end, phase);
            end.viewport_revision = revision;
            let result = gesture.finish(end);
            assert_eq!(result.is_ok(), accepted);
            if accepted {
                assert_eq!(
                    result.unwrap(),
                    EditCommand::Transform(RasterTransform {
                        offset: [4, -3],
                        ..RasterTransform::default()
                    })
                );
            }
        }
    }

    #[test]
    fn invalid_or_cancelled_lasso_never_emits_a_partial_artwork_command() {
        let sample = |x: f64, phase| StylusSample {
            sequence: 1,
            timestamp_ns: 1,
            device_id: 1,
            phase,
            position_document: Point { x, y: x % 2.0 },
            pressure: 1.0,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons(0),
            eraser: false,
            viewport_revision: 1,
        };
        for has_selection in [true, false] {
            let mut tap = EditGesture::begin(
                DrawingTool::Lasso,
                EditSettings::default(),
                [0; 4],
                has_selection,
                sample(1.0, PointerPhase::Begin),
            );
            tap.push(sample(1.1, PointerPhase::Move));
            assert_eq!(
                tap.finish(sample(1.0, PointerPhase::End)),
                Ok(EditCommand::ClearSelection)
            );
        }
        for failure in [
            "cancel",
            "overflow",
            "viewport",
            "nonfinite",
            "short",
            "valid",
        ] {
            let mut gesture = EditGesture::begin(
                DrawingTool::Lasso,
                EditSettings::default(),
                [0; 4],
                false,
                sample(0.0, PointerPhase::Begin),
            );
            let count = if failure == "overflow" {
                4097
            } else if failure == "short" {
                1
            } else {
                3
            };
            for x in 1..count {
                gesture.push(sample(f64::from(x), PointerPhase::Move));
            }
            let mut end = sample(0.0, PointerPhase::End);
            match failure {
                "cancel" => end.phase = PointerPhase::Cancel,
                "viewport" => end.viewport_revision = 2,
                "nonfinite" => end.position_document.x = f64::NAN,
                "short" => end = sample(1.0, PointerPhase::End),
                _ => {}
            }
            assert_eq!(gesture.finish(end).is_ok(), failure == "valid", "{failure}");
        }
    }
}
