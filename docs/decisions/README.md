# 아키텍처 결정 기록

이 색인은 선택의 이유와 대체 관계를 기록한다. 제품 목표는 [제품 원칙](../../PRODUCT.md), 현재 구현과 기기 검증 범위는 [지원표](../platform-support.md), 공개 버전에 들어간 동작은 [변경 기록](../releases/)을 본다. **채택**은 선택한 설계, **검증**은 기록된 환경에서 확인한 동작이며, 둘 다 그 자체로 배포를 뜻하지 않는다.

| 상태 | 결정 | 근거 |
|---|---|---|
| 확정 | UI shell과 drawing/document core를 분리 | Dioxus Native 위험을 제품 전체 위험으로 전파하지 않기 위해 |
| 확정 | stroke 중 GPU-first working tiles | input-to-visible latency를 최우선으로 하기 위해 |
| 확정 | 닫힌 stroke는 immutable snapshot으로 materialize | 저장, undo, crash recovery, headless export를 위해 |
| 확정 | Save와 export는 별도 failure domain | export 실패가 프로젝트 보존을 취소하지 않게 하기 위해 |
| 확정 | semantic stroke와 exact tile result를 함께 기록 | timelapse와 미래 brush version 변화 모두 견디기 위해 |
| 확정 | Vello는 vector renderer adapter | raster brush, document schema, history의 소유자가 아니므로 |
| 대체됨(UI) | [Dioxus Desktop UI + native WGPU child canvas](ADR-0008-dioxus-desktop-child-canvas.md) → [Windows·웹 공용 GPUI](ADR-0066-gpui-editor.md) | 네이티브 입력·캔버스 분리는 유지하고 기본 편집 UI를 교체했다. |
| 조건부 | [redb를 native project backend로 채택](ADR-0002-project-store.md) | durable stroke/DAG reopen, invalid 보존, scratch process-kill probe 통과; 대용량·power-loss recovery 대기 |
| 조건부 | [persistent GPU texture로 첫 잉크 표시](ADR-0003-gpu-live-stroke.md) | release GPU 제출과 layer/viewport readback 통과; 실제 input-to-visible/present 대기 |
| 대체됨 | [닫힌 획 CPU 재실행](ADR-0005-stroke-materialization.md) → [GPU 타일 확정](ADR-0072-gpu-ink.md) | 표시와 저장 픽셀을 맞추고 재실행 비용을 제거한다. |
| 확정 | [history branch와 root cursor를 보존](ADR-0006-branch-preserving-history.md) | 모든 child 보존·명시 redo 선택·4K pointer-only 측정 통과 |
| 확정 | [validated layer/dock trees와 coordinate-scoped composite invalidation](ADR-0007-editor-layer-and-layout-model.md) | exact invalidation, versioned durable LayerTree, typed dispatcher와 dock-remount authority 수용성 통과 |
| 확정 | [종료 중 창 유지와 PNG 복구](ADR-0009-close-and-export-recovery.md) | bounded admission 종료, 비동기 drain/join, 실패 시 durable reopen과 Save retry |
| 확정 | [snapshot별 레이어 상태](ADR-0010-snapshot-layer-history.md) | tree/pixel 원자적 commit과 삭제·metadata Undo/reopen |
| 확정 | [래스터 Reference metadata](ADR-0011-reference-layer-metadata.md) | 구버전 호환성, history 복원과 일반 PNG 불변 |
| 조건부 | [기본 선택·채우기 CPU 계약](ADR-0012-basic-selection-and-paint.md) | 독립 기대 픽셀·history·프로세스 reopen·PNG 통과; desktop 비동기 도구 연결 대기 |
| 검증 대기 | 128×128 tile | 64/128/256 latency·memory·metadata benchmark 필요 |
| 검증 대기 | GPU→CPU materialization 방식 | readback, CPU replay, hybrid 비교 필요 |

결정이 바뀌면 이 표만 덮어쓰지 않는다. `ADR-xxxx-title.md`를 추가해 상황, 선택지, 결정, 결과, 되돌림 조건을 기록한다.

## 2026-09-05~06 후속 결정

아래 기록은 앞 표의 당시 연결 대기 상태를 보완한다. 전체 Sprint 완료 판정은
[현재 gate 목록](../status-plan-2026-09-06.md)을 따른다.

| 범위 | 결정과 근거 |
|---|---|
| 선택·편집의 native 경로 | [비동기 작업](ADR-0013-asynchronous-selection-edit.md), [선택 stroke 저장](ADR-0014-selected-stroke-replay.md), [GPU clipping](ADR-0015-gpu-selected-painting.md), [native 도구](ADR-0016-native-selection-tools.md), [gesture 표시](ADR-0017-edit-gesture-guides.md) |
| History/layer 비동기 처리 | [ADR-0018](ADR-0018-asynchronous-history-and-layers.md) |
| 도킹 | [설정 복원](ADR-0019-workspace-layout-persistence.md), [toolbar/stack](ADR-0020-dockable-toolbar-entries.md), [mouse capture/cancel](ADR-0021-dock-pointer-capture.md) |
| 색·기본 편집 | [HSV](ADR-0022-direct-color-picker.md), [정수 raster 변형](ADR-0023-basic-raster-transforms.md), [page 저장](ADR-0024-page-history-storage.md), [page resize/crop](ADR-0025-page-resize-crop.md) |
| 성능 계측과 UI 대기 | [고정 histogram](ADR-0026-bounded-desktop-timing.md), [paced workload](ADR-0027-paced-desktop-performance.md), [WM_PAINT wake](ADR-0028-windows-paint-wakeup.md) |
| PNG 색상과 Godot | [sRGB 경계](ADR-0029-srgb-boundaries.md), [실제 Godot 재수입](ADR-0030-godot-png-acceptance.md) |
| History 복원 비용 | [GPU 타일 유지](ADR-0031-retain-unchanged-history-tiles.md), [CPU 버퍼 재사용](ADR-0032-reuse-history-cpu-buffers.md), [worker 접수→복원 frame](ADR-0034-history-adoption-frame-timing.md), [root 읽기 중복 제거](ADR-0036-deduplicate-root-object-loads.md) |
| Windows 셸 | [Open With 소유권 보존](ADR-0033-open-with-progids.md), [초기 포커스 실패](ADR-0035-webview-startup-focus.md) |
| History 비교 중복 제거 | [CPU/GPU 비교 결과 공유](ADR-0037-compare-history-tiles-once.md) |
| History 지연 원인 계측 | [작업별 worker/화면 시간 연결](ADR-0038-correlated-history-worker-timing.md) |

## 2026-09-08 다음 알파판

| 범위 | 결정과 근거 |
|---|---|
| 다른 이름으로 저장 | [닫힌 프로젝트 전체 복사와 no-clobber 게시](ADR-0041-save-as.md) |
| 알파 설치 파일 연결 | [안정적인 실행 경로와 등록 소유권](ADR-0042-alpha-file-associations.md) |
| 편집 창 수명 | [단일 인스턴스와 activation pipe](ADR-0043-activation-pipe-shutdown.md) → [그림별 편집 창과 쓰기 잠금](ADR-0067-document-windows.md) |
| Sparse CPU 합성 | [전체 raster 임시 버퍼 대신 타일/page 교차 행 합성](ADR-0044-tile-intersection-cpu-composite.md) |
| Windows 렌더 격리 | [Render actor, HWND 생존과 비동기 종료](ADR-0045-windows-render-actor-lifetime.md) |
| Web UI 합성 | [Windows composition host와 후속 플랫폼 어댑터 계약](ADR-0046-web-ui-over-native-canvas.md) |
| 히스토리/도구 창 | [128단계 우회, 세 패널 분리와 목업 단축키 복원](ADR-0047-bounded-history-and-brush-panels.md) |
| 저장 크기 | [타일 무손실 압축, 참조 회수와 최신 redb/SQLite 비교](ADR-0048-compressed-tile-storage.md) |
| 알파 변환 | [redb 4.2와 제거 가능한 알파 자동 변환](ADR-0049-redb4-alpha-upgrade.md) |
| 그림 클립보드 | [원본 픽셀 보존, 외부 이미지 붙여넣기와 실패 원자성](ADR-0050-artwork-clipboard.md) |
| 기본 브러시 표현 | [독립 필압·경도·도구 기억과 engine1/2 저장 호환](ADR-0051-basic-brush-controls.md) |
| 보기/임시 색 채취 | [반전 좌표·원래 도구 유지·표시 합성의 Solo 의미](ADR-0052-view-and-temporary-picker.md) |
| 페이지 밖 선택 | [Signed ROI·선택 조합·유한 반전·저장 호환](ADR-0053-signed-selection.md) |
| 최소 선 보정 | [위치 보정·끄기·live/저장 평가 입력 일치](ADR-0054-minimal-stroke-smoothing.md) |
| 자유 변형 코어 | [원본 고정 보간·세대별 미리보기·확정/취소 계약](ADR-0055-free-transform-transaction.md) |
| 선화 밑색 | [참조 연결 채우기·틈 닫기·AA 받침·선택 경계 연산](ADR-0056-flat-fill-and-selection-morphology.md) |
| 명암 합성 | [Alpha lock·하위 clipping stack·Normal/Multiply 계약](ADR-0057-shading-compositing-contract.md) |
| Root 인덱스 저장 | [무손실 압축과 일회성 알파 재구성](ADR-0058-compressed-root-storage.md) |

## 웹 실험판

문서·외부 작성창 연결: [ADR-0065 Starlight 문서와 범용 유저스크립트](ADR-0065-starlight-docs-and-composer-userscript.md).

| 상태 | 결정과 근거 |
|---|---|
| 초기 실험·UI 대체됨 | [별도 웹 호스트와 복구 실험](ADR-0059-web-editor-spike.md) → [공용 Dioxus 화면](ADR-0060-shared-dioxus-editor-ui.md) → [공용 GPUI](ADR-0066-gpui-editor.md). 이전 웹 파일 및 Dioxus UI 제한을 현재 계약으로 읽지 않는다. |
| 저장 형식 통합·로컬 검증 중 | [브라우저와 데스크톱의 NTDR 저장 형식 공유](ADR-0061-shared-ntdr-browser-storage.md). 별도 웹 파일 대신 같은 redb/레코드/타일 코덱을 사용한다. |
| 로컬 검증 | [저장 Worker와 NTDR 복구](ADR-0062-worker-ntdr-recovery.md), [짧은 획과 연필 양자화](ADR-0063-short-stroke-contact-and-pencil-quantization.md) |
| 공용 편집 연결·로컬 검증 | [선택·채움·변형·그룹·도킹과 저장 위치 없는 새 그림](ADR-0064-shared-editor-commands.md). 편집 코드는 공유하고 commit/클립보드/수명은 호스트가 담당한다. |
| 웹 그리기 | [WebGPU 획과 웹 문서의 타일 확정](ADR-0068-web-ink.md). 실시간 그리기와 복구 저장의 경계를 정한다. |

Windows와 웹 편집 UI의 구현과 검증은 [ADR-0066](ADR-0066-gpui-editor.md)에 기록합니다.

- [0069 · Outlink 단일 편집자와 파일 소유권](ADR-0069-outlink.md)
- [0070 · 편집기 버튼과 전환의 시각 규칙](ADR-0070-editor-controls.md)
- [0071 · 단일 실행 파일과 내장 웹 편집기](ADR-0071-one-executable.md)
- [0072 · GPU 잉크를 그대로 저장](ADR-0072-gpu-ink.md)
- [0073 · 데스크톱과 웹의 의존성 및 NTDR 호환성](ADR-0073-stable-dependencies.md)
- [0074 · 컴팩트 리본과 클래식 메뉴](ADR-0074-compact-ribbon.md) · 설계 채택. 리본의 버튼 표기는 0070을 보완한다.
- [0075 · GPU 미리보기와 작품 확정](ADR-0075-gpu-previews.md) · 0072의 원칙을 보정과 필터까지 확장한다.
- [0076 · 마우스 관측값과 앱 추정값](ADR-0076-mouse-observations.md) · 과거 구현 기록. 커서 정렬과 격자 복원은 0077에서 폐기했다.
- [0077 · 장치 입력과 선 보정](ADR-0077-input-and-stroke-path.md) · 시스템 포인터의 위치를 보존한다. 0054의 기본값과 0076의 위치 처리 방식을 대체한다.
- [0078 · 획의 확정 구간과 미확정 구간](ADR-0078-live-stroke-tail.md) · 0072의 GPU 잉크를 확장한다. 마지막 구간만 교체하고 획 전체를 한 번에 기록한다.
- [0079 · Linux 캔버스와 편집 UI를 한 창에서 합성](ADR-0079-linux-gpui-canvas.md) · 0073의 Linux 자식 창을 GPUI와 같은 장치에서 그리는 GPU 텍스처로 교체한다.
- [0080 · 축소 화면에서 페이지 밖 그림 다시 그리기](ADR-0080-workspace-projection.md) · 뷰가 고정된 동안 변경된 화면 영역만 다시 합성한다.
- [0081 · 붓끝과 질감](ADR-0081-brush-material.md) · 붓끝, 문서에 고정되는 질감, 획마다 달라지는 표현과 밑색 읽기를 분리한다.
- [0082 · 선택 범위를 보존하는 GPU 필터](ADR-0082-gpu-filter-controls.md) · 0075의 적용 경로에 색 보정과 공간 필터를 추가한다.
- [0083 · 데스크톱 문서 한 개에 연결하는 MCP](ADR-0083-desktop-mcp.md) · 창과 명령줄이 같은 작업자를 사용하고, AI를 통한 편집은 히스토리 노드에 기록한다.
- [0084 · 붓에 저장하는 합성 모드와 경도](ADR-0084-brush-blend-and-hardness.md) · 도구별 합성과 실제 중심 반경을 보존하는 설정 이관을 정의한다.
- [0085 · 붓 선택과 획 끝 모양](ADR-0085-brush-choice-and-taper.md) · 붓별 조절값, 장치별 예시와 획 시작·끝의 미리보기 및 확정을 정의한다.
- [0086 · 네이티브 브러시 획의 묶음 저장](ADR-0086-native-stroke-saves.md) · 획별 실행 취소를 유지하면서 편집 확정과 NTDR의 기록 완료를 분리한다.
- [0087 · 획의 속도와 끝 모양](ADR-0087-speed-taper.md) · 붓의 길이 설정과 속도에 따른 강도를 분리하고, 그릴 때의 배율을 보존한다.
