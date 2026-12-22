# Windows 배포

홈페이지: <https://nyabia.github.io/nyatidraw/>
소스/배포: <https://github.com/nyabia/nyatidraw>

## 버전과 업데이트

0.1.28부터 `MAJOR.MINOR.PATCH`를 사용한다. 태그는 `v0.1.28`, Cargo와 설치 패키지 버전은 `0.1.28`이다. 같은 변경에 workspace 버전과 `docs/releases/<버전>.md`를 반영하고, 해당 커밋의 Windows CI와 웹 빌드가 성공한 뒤 태그를 붙인다. 과거 알파 태그와 설치 파일은 바꾸지 않는다.

## alpha.27 공개판 확인

- [공개 릴리스](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.27)의 파일 7개를 내려받아 크기와 SHA-256을 확인했다. `SHA256SUMS.txt`의 6개 항목과 두 업데이트 피드의 패키지 이름·크기·해시도 실제 파일과 일치했다.
- 빈 업데이트 캐시에서 alpha.26이 GitHub의 alpha.27 전체 패키지를 직접 내려받았다. **저장 후 업데이트**로 새 프로세스가 같은 `.ntdr`을 열었고, 다시 내보낸 64×64 PNG가 업데이트 전과 픽셀 단위로 같았다. 새 프로세스는 시스템 DLL이 아닌 설치 폴더의 `VCRUNTIME140.dll`을 사용했다.
- 새 설치·저장 실패·오프라인 검증 조건은 [릴리스 노트](releases/0.1.0-alpha.27.md)에 있다. alpha.26 자체가 DLL 누락으로 열리지 않는 PC에서는 앱 안에서 업데이트할 수 없으므로 alpha.27 설치 파일을 직접 실행한다.

## alpha.25 배포 검증

호스트가 요청한 그림만 브라우저에서 복구한다. [연동 방법](web-embedding.md#브라우저에서-작업-복구) · [릴리즈 노트](releases/0.1.0-alpha.25.md).

- 공식 GPUI 웹·복구 Worker 릴리스 빌드, 변경 크레이트 테스트와 WASM Clippy, fmt, 연동 JS 구문 검사를 통과했다.
- 격리 Edge에서 1920×1080 흰 레이어 위 두 레이어에 그린 뒤 브라우저 프로세스 트리를 강제 종료했다. 같은 프로필에서 호스트가 800×600 새 캔버스를 요청해도 원래 문서가 열렸다. 전체 그림과 세 레이어를 각각 숨긴 PNG 네 쌍의 RGBA가 종료 전후 일치했다.
- 같은 키의 두 번째 창은 차단됐고 다른 키·호스트는 빈 그림으로 열렸다. 취소와 단순 수신 확인은 작업을 보존했고 첨부 성공 확인 뒤에는 같은 키로도 새 그림이 열렸다. 옵션 없는 임베드는 1024×768 투명, 독립 실행은 1280×720 투명으로 시작했다.
- 이 검증은 웹 복구에 관한 것이다. 설치 업데이트, 물리 펜·iPad와 기존 버전에서 발생한 종료의 원인은 확인하지 않았다.
- [태그 작업](https://github.com/nyabia/nyatidraw/actions/runs/46948969007)의 Windows 검사·패키징과 [alpha.25 공개](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.25)는 성공했다. 공개 자산 7개 전부의 크기·GitHub SHA256과 `SHA256SUMS.txt` 여섯 항목을 대조했다. 이어진 Pages 작업은 GPUI의 nightly Clippy에서 중단됐다. 기존 태그와 Windows 패키지는 교체하지 않고 웹 초기화 future만 별도로 힙에 고정한다.

## alpha.23 배포

Windows 상대 마우스의 소수 이동 수집과 웹의 raw/coalesced 입력 선택을 정리하고,
선택적인 공통 손떨림 보정을 입력 수집과 분리한다. 기본값 0은 정확한 우회이며
도구 속성의 불투명도 아래 슬라이더와 숫자로 조절한다.

- 전체 workspace 테스트·Clippy, WASM Clippy, fmt, Windows/웹 release 및 문서 빌드 통과.
- 격리한 Windows release 창에서 그리기·강도 변경·Undo/Redo·저장·정상 종료와 새
  프로세스 재열기를 확인했다. 원본 PNG와 별도 CLI 재출력 PNG의 RGBA가 일치했다.
- 격리 Edge의 59%·100%·26% 배율 그리기와 슬라이더를 확인했다. 브라우저 프로세스
  재시작의 자동 복구, NTDR 명시적 열기, 네이티브 CLI 출력 모두 같은 RGBA를 보존했다.
- 물리 raw 마우스·펜의 품질, Windows 가속 감각, iPad/Pencil과 설치 업데이트는
  미검증이다. 자동화 입력은 그 증거로 취급하지 않는다. 사용자 설치본은 교체하지 않았다.
- 소스 `54fd7c4`의 [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/41178210138)가
  성공했다. [첫 웹 게시](https://github.com/nyabia/nyatidraw/actions/runs/41178210042) 후
  공개 Edge에서 그리기·강도 변경·프로세스 재시작 복구와 PNG 픽셀 일치를 확인했다.
  공개 본체·복구 Worker 등 12개 파일은 Pages 산출물과 바이트 단위로 같았다.
- 태그 `v0.1.0-alpha.23`의
  [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/41178210123)이 Windows
  검사·빌드·패키징·공개를 완료했다. [공개 자산](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.23)
  7개의 GitHub 크기·SHA256과 `SHA256SUMS.txt`의 6개 항목, JSON·legacy 업데이트 피드,
  Portable 및 nupkg manifest와 라이선스 구성을 확인했다. 설치 파일은 14,900,792 bytes,
  SHA256 `01d339bb59f718875165daa56004332f75cad8ca3c4e92eebd0a48df7ff57977`다.
  공개 패키지의 실행 파일에도 시작 실패를 일으켰던 `GetWindowSubclass` import가 없다.
- 릴리즈 후속 Pages도 성공했지만 기본 `release.json`과 실제 Edge 다운로드 버튼에는
  alpha.22가 남아 있었다. 해당 Pages 산출물은 alpha.23을 포함했다. 동일 소스의
  [홈페이지 재게시](https://github.com/nyabia/nyatidraw/actions/runs/41179728944) 성공 후
  기본 URL과 실제 버튼 모두 alpha.23 설치 링크를 가리켰고, 공개 파일 12개가 최종
  산출물과 바이트 단위로 일치했다. 편집기·Worker 10개 파일은 이미 공개 조작·복구를
  검증한 첫 게시 파일과 동일하다. 이전 응답이 남은 원인은 로그만으로 확정하지 않았다.

[릴리즈 노트](releases/0.1.0-alpha.23.md), [검증 상세](measurements/input-precision.md).

## alpha.22 배포

레이어 옵션 메뉴, hover/focus 도움말, 조용한 웹 자동 복구 상태표시,
선택·변형·타임라인·캔버스 설정의 종료 동선을 공용 UI에 반영한다.
Windows 그림 이동에는 작업자 기반 임시 픽셀 미리보기를 추가했고,
변경 타일만 올리며 취소 시 원본을 복원한다. 내비게이터 미리보기는
하단 버튼을 덮지 않도록 표시 크기와 입력 좌표를 함께 맞춘다.

- 전체 workspace 테스트 280개, 전체/웹 Clippy, fmt, DX Windows/웹 release 빌드 통과.
- Edge의 드래그 중 표시·취소·Undo 및 프로세스 종료 후 자동 복구/NTDR 재열기에서
  앱 출력 PNG 기준 RGBA 일치. 메뉴·키보드·터치 에뮬레이션 검사 통과.
- Windows release 시험 창은 실행했으나 수동 조작 검사가 중단되어 최종 네이티브
  드래그 표시와 설치 업데이트는 미검증. 물리 iPad/Pencil/Windows 펜 검증도 별도다.
- `88caa8e`의 [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/41171601359)가
  성공했다. [웹 게시](https://github.com/nyabia/nyatidraw/actions/runs/41171601342)도 성공했다.
  공개 홈페이지·편집기·복구 Worker 12개 파일은 해당 Pages 산출물과 바이트 단위로 일치했다.
- 새 Edge 프로필로 공개 웹에서 레이어 메뉴·취소 초점·도움말·그리기·자동 복구·PNG 출력을
  확인했다. 브라우저 프로세스 종료 후 복구 출력은 이전 PNG와 정확히 같은 RGBA였다.
  이 첫 웹 게시의 다운로드 안내는 당시 공개 중인 alpha.21을 가리켰다.
- 공개 iframe 데모에서 64×64 새 그림 교체 후 허위 저장 실패 알림과 자동 복구 표시가
  모두 없었으며, 완료 시 호스트가 330-byte PNG를 수신했다.
- `v0.1.0-alpha.22`의 [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/41171601333)은
  Windows 패키징·공개와 Pages 게시까지 성공했다. 자산 7개의 GitHub 크기·SHA256,
  `SHA256SUMS.txt`의 6개 항목, JSON·legacy 업데이트 피드와 포터블 구성을 확인했다.
  설치 파일은 14,892,183 bytes이며 SHA256은
  `59ff4157121fc10f242e55590b8690fa1b2a95da315ec39f9c7d22f14d5f7d09`다.
  사용자 설치본은 교체하지 않았다.
- 이 작업의 Pages 산출물은 alpha.22 안내를 포함하지만 기본 공개 `release.json`과
  실제 Edge 다운로드 버튼에는 alpha.21이 남아 있었다. 편집기 본체와 Worker 파일은
  검증한 새 코드와 같았다. Worker manifest 차이는 JSON 키 순서뿐이다.
  Windows 태그와 자산은 변경하지 않았다.
- 검증 문서 커밋 `225805a`의
  [홈페이지 재게시](https://github.com/nyabia/nyatidraw/actions/runs/41173196477)가 성공했다.
  기본 공개 `release.json`과 실제 Edge 다운로드 버튼 모두 alpha.22 설치 링크를 가리켰다.
  홈페이지·편집기·Worker 12개 파일은 최종 Pages 산출물과 바이트 단위로 일치했다.
  웹 본체와 Worker 코드는 앞서 공개 조작·저장·재열기를 검증한 파일과 동일하다.
  이전 게시가 오래된 안내를 반환한 원인은 로그만으로 확정하지 못했다.

[릴리즈 노트](releases/0.1.0-alpha.22.md), [검증 상세](ux-workflow-review.md).

## alpha.21 배포

웹의 그림 이동 미리보기, 레이어 터치 구분, 타임라인 닫기, 아이콘과 약한 필압의
연필·브러시 처리를 수정한다. [릴리즈 노트](releases/0.1.0-alpha.21.md)와
[입력·편집 검증](ipad-web-feedback.md)에 저장·프로세스 재시작·별도 네이티브 재열기,
GPU 비교 및 미검증 하드웨어 범위를 기록했다. 사용자 요청으로 태그 배포를 진행한다.
실제 iPad Safari/Pencil, 설치 업데이트와 alpha.20의 Windows 마스크 표시 문제는
검증 완료로 간주하지 않는다.

- 소스 `3c80749`, 태그 `v0.1.0-alpha.21`의
  [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/40709309511)가 성공했다.
  [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/40709309222)의 소스 검사·
  Windows release 빌드·패키징·사전 릴리즈 공개·Pages 게시가 성공했다.
- [공개 릴리즈](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.21)의
  자산 7개를 내려받아 GitHub 크기·SHA256 digest 7/7과 `SHA256SUMS.txt`의
  6개 항목을 확인했다. JSON·legacy 업데이트 피드의 제품 ID·버전·Full 타입·
  크기·SHA1/SHA256이 일치했다. 포터블 manifest, 실행 파일 헤더와 라이선스·
  제삼자 고지도 확인했다. 설치 파일은 14,790,068 bytes,
  SHA256 `bbdab92c1f0d4a55f608a82dc3d58bd00fbe60b30e5615203c2a50cf8506a1bb`다.
  사용자 설치본은 교체하지 않았다.
- [최초 웹 게시](https://github.com/nyabia/nyatidraw/actions/runs/40709309453) 후
  [공개 웹 조작·복구 검사](ipad-web-feedback.md#alpha21-공개-웹-확인)를 통과했다.
  공개 본체·복구 Worker 등 11개 파일이 해당 Pages 산출물과 일치했다.

릴리즈 Pages의 `release.json` 산출물은 alpha.21이었지만 완료 후 기본 공개 URL과
실제 Edge 다운로드 버튼에는 alpha.20이 남아 있었다. 웹 본체와 Worker 파일은
이미 확인한 alpha.21과 같았으며 manifest의 바이트 차이는 JSON 키 순서뿐이었다.
검증 기록 커밋 `8c6de80`의
[홈페이지 재게시](https://github.com/nyabia/nyatidraw/actions/runs/40713662405) 성공 후
기본 `release.json` URL과 실제 Edge 다운로드 버튼에서 alpha.21 설치 링크를 확인했다.
최종 공개 파일 11개는 재게시 산출물과 바이트 단위로 일치했다. 웹 본체와 Worker의
해시는 앞서 공개 웹 조작·복구를 검증한 파일과 같았다. Windows 태그와 자산은
교체하지 않았다.

## alpha.20 배포 검증

일러스트 마무리와 게임 아트 제작을 함께 확장하는 알파 릴리즈다.

- 일러스트와 게임 아트 작업, 래스터 애니메이션, 마스크·feather, 그룹 변형,
  추가 합성 모드, 크기 지정 PNG와 스프라이트 시트 출력을 포함한다.
- workspace 코어 테스트와 Clippy, Windows·웹 빌드, 실제 웹/Windows 조작과
  scratch 작품의 저장·별도 프로세스 재열기 결과는
  [통합 검증](workflow-expansion-validation.md)에 기록했다.
- Windows에서 메뉴 뒤 마스크가 다르게 보이는 캡처 문제는 원인 미확정이다.
  파일·PNG 보존과 별개로 최종 표시 gate는 미완료이며 릴리즈 노트에 명시한다.
- 실제 설치/업데이트·물리 펜·iPad Safari 검증을 통과했다고 주장하지 않는다.

[변경 내용과 호환성 제한](releases/0.1.0-alpha.20.md).

- 소스 `2db4046`, 태그 `v0.1.0-alpha.20`의
  [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/40672956885)가 성공했다.
  [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/40672964729)의 검증·
  Windows release 빌드·패키징·사전 릴리즈 공개·Pages 게시도 성공했다.
- [공개 릴리즈](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.20)의 자산 7개를
  내려받아 GitHub 크기·SHA256 digest 7/7, `SHA256SUMS.txt`의 6개 항목을 확인했다.
  JSON·legacy 업데이트 피드의 제품 ID·버전·Full 타입·크기·SHA1/SHA256이 일치했다.
  포터블 manifest의 `NyatiDraw` / `0.1.0-alpha.20` / `nyatidraw.exe` /
  `nyatidraw-alpha` / `win-x64`, 실행 파일 헤더·라이선스 원문·제삼자 고지도 확인했다.
  설치 파일은 14,778,042 bytes,
  SHA256 `952179c19ba63100126b1e09454b38b613bcf2ac0626d243d72964a24981aebf`다.
  설치본은 교체하지 않았다.
- 격리 Edge에서 실제 공개 웹에 scratch 마스크·2프레임 애니메이션 파일을 열었다.
  마스크 편집 후 Ctrl+A·Esc, 숫자 입력의 Ctrl+A·Esc 복원을 확인했다.
  브라우저 프로세스를 종료하고 같은 프로필로 재시작한 뒤 두 프레임과 마스크 상태가
  복구됐고, 36×36 프레임 미리보기의 데이터 URI 해시는 재시작 전후 일치했다.
  이는 실제 공개 웹과 복구 Worker 확인이며 물리 펜·iPad·Windows 설치 검증은 아니다.

릴리즈 Pages 완료 직후 기본 공개 `release.json`과 실제 Edge 다운로드 버튼에는
alpha.19가 남아 있었다. 같은 소스의
[홈페이지 재게시](https://github.com/nyabia/nyatidraw/actions/runs/40675721594) 성공 후
기본 `release.json`과 실제 Edge 다운로드 버튼에서 alpha.20 설치 링크를 확인했다.
재게시 산출물의 웹 본체·복구 Worker 파일 이름도 위 공개 웹 검증 대상과 일치했다.
Windows 태그와 릴리즈 자산은 교체하지 않았다.

## alpha.19 배포 검증

사용자가 큰 그림의 축소 표시 수정과 배포를 승인했다. 웹과 Windows의 공용 GPU 표시
경로를 개선하며 원본 픽셀·Undo·NTDR·PNG는 변경하지 않는다.

- 실제 GPU 축소 패턴 24개 조건, 원본 보존·1:1/확대·반투명 경계·비가시 갱신·홀수 크기 검사 통과.
- 기존 레이어 GPU 회귀 검사, workspace 핵심 테스트·Clippy·fmt,
  WASM UI/Worker Clippy, 웹·Windows release 빌드 통과.
- 격리 Edge에서 화면 맞춤·축소 획·Undo·보기 회전·별도 프로세스 복구를 확인했다.
  PNG 복사의 디코딩 픽셀은 수정 전과 같은 SHA-256이었다.
- 물리 펜·iPad Safari·설치 업데이트·지연 수치는 이번 검증에 포함하지 않는다.
  내비게이터·레이어 썸네일과 픽셀 변형 축소는 별도 경로이며 이번 변경 대상이 아니다.

- 소스 `6a13692`, 태그 `v0.1.0-alpha.19`의
  [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/38408316729)가 성공했다.
  [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/38408323668)의 source 검사·
  Windows release 빌드·패키징·사전 릴리즈 공개·Pages 게시가 성공했다.
- [공개 릴리즈](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.19)의 자산 7개를
  내려받아 GitHub 크기·SHA256 digest 7/7, `SHA256SUMS.txt`의 6개 항목을 확인했다.
  JSON·legacy 업데이트 피드의 제품 ID·버전·Full 타입·크기·SHA1/SHA256이 일치했다.
  포터블 manifest의 `NyatiDraw` / `0.1.0-alpha.19` / `nyatidraw.exe` /
  `nyatidraw-alpha` / `win-x64`, MIT·Apache 라이선스 원문·Lucide 고지도 확인했다.
  설치 파일은 14,334,434 bytes,
  SHA256 `5b1bbf24c4db615470ea8c57223e5e34b4dad4aa68a2138b2c107c01d89b7af4`다.
- [Website 게시](https://github.com/nyabia/nyatidraw/actions/runs/38408316557)가 성공했고,
  [공개 웹 확인](measurements/viewport-minification.md#공개-웹-확인)에서 실제 축소 표시와
  PNG 픽셀 보존을 확인했다. 공개 본체·Worker 파일 해시는 Pages CI 산출물과 일치했다.

[변경 내용](releases/0.1.0-alpha.19.md), [축소 표시 검증](measurements/viewport-minification.md).
릴리즈 Pages 산출물의 `release.json`은 alpha.19였지만, 완료 직후 기본 공개 URL과
실제 Edge 다운로드 버튼은 alpha.18을 반환했다. 검증 기록 커밋 `946ecf8`의
[홈페이지 재게시](https://github.com/nyabia/nyatidraw/actions/runs/38411329665) 성공 후
기본 `release.json` URL과 실제 Edge 다운로드 버튼에서 alpha.19 설치 링크를 확인했다.
Windows 태그와 릴리즈 자산은 교체하지 않았다.

## alpha.18 배포 검증

무파일 낙서·PNG 복사 요청과 함께 사용자가 게시를 승인했다. 이 버전에는 앞선 로컬
채우기·색 보정·러프 색상화·PNG 레이어 가져오기·그룹 복제·보기 회전·참조 창 보완도 포함한다.

- workspace 전체 핵심 테스트, Windows 전체 타깃 Clippy, WASM UI/Worker Clippy,
  fmt·JavaScript 문법 검사, 웹/Worker release 빌드와 Astro/Starlight 문서 빌드를 통과했다.
- 새 브라우저 프로필에서 저장 파일 없이 그리기·실제 PNG 클립보드 쓰기·권한 실패 후 보존,
  프로세스 재시작 복구·새 그림 교체를 확인했다.
- Windows는 관리 복구 문서와 PNG 짝이 있는 기존 프로젝트를 구분하고,
  독립 복사 작업의 핵심 픽셀·실패 보존·별도 프로세스 복구를 검사했다.
- Windows의 실제 다른 앱 붙여넣기·설치 업데이트·물리 펜은 이번 검증에 포함하지 않는다.
  사용자 작품과 설치본을 자동 교체하지 않는다.

- 소스 `110698c`, 태그 `v0.1.0-alpha.18`의
  [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/38354501826)에서
  source 검사·Windows release 빌드·패키징·사전 릴리즈 공개·Pages 게시가 성공했다.
  별도 [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/38354498403)도 성공했다.
- [공개 릴리즈](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.18)의
  자산 7개를 실제 다운로드해 GitHub 크기·SHA256 digest와 대조했다.
  `SHA256SUMS.txt`의 6개 항목, JSON·legacy 업데이트 피드의 제품 ID·버전·크기·SHA1/SHA256,
  포터블 manifest의 `NyatiDraw` / `0.1.0-alpha.18` / `nyatidraw.exe` /
  `nyatidraw-alpha` / `win-x64`가 일치했다. 양쪽 라이선스 원문과 Lucide 고지도 확인했다.
  설치 파일은 14,326,748 bytes,
  SHA256 `63c52ce512c320a6149cd001bc18d90a4a75d796194c1dcba1044e67c4460eda`다.
- [공개 웹 확인](measurements/unsaved-drawing.md#공개-웹-확인)에서 저장 파일 없이 그린 후
  실제 PNG 복사·붙여넣기를 확인했다. 본체·복구 Worker·문서 파일이 Pages CI 산출물과 일치했다.
- 최초 릴리즈 Pages 완료 후 공개 `release.json`과 Edge 다운로드 버튼은 alpha.17이었다.
  릴리즈 Pages 산출물의 `release.json`은 alpha.18이었다.
  검증 기록 커밋 `7af368d`의
  [홈페이지 재게시](https://github.com/nyabia/nyatidraw/actions/runs/38356076893)가 성공한 뒤
  기본 `release.json` URL과 실제 Edge 다운로드 버튼에서 alpha.18 설치 링크를 확인했다.
  기존 태그·Windows 릴리즈 자산은 교체하지 않았다.

[변경 내용](releases/0.1.0-alpha.18.md), [무파일 낙서 검증](measurements/unsaved-drawing.md),
[앞선 통합 검증](core-workflow-completion.md)에 실제 입력·설치 등 검증하지 않은 경계를 유지한다.

## 문서 사이트·작성창 유저스크립트 게시

Astro/Starlight 사용자 문서와 범용 유저스크립트는 Windows 버전과 별도로 Website workflow로 배포한다.
소스 `796b015`의 [Pages 게시](https://github.com/nyabia/nyatidraw/actions/runs/36338004353)와
[공개 URL·파일 해시 검증](measurements/docs-userscript.md)이 완료됐다.
홈페이지의 문서 메뉴는 `/nyatidraw/docs/`로 연결되며 기존 guide URL도 유지한다.
이 문서 사이트 게시 시점의 앱 태그는 alpha.17이었다. 확장 관리자·사이트별 실제 첨부는 아직 미검증이다.

## alpha.17 배포 확인

- 소스 `8825105`, 태그 `v0.1.0-alpha.17`.
  [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/36297741991)와
  [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/36297742146)의
  검증·release 빌드·패키징·사전 릴리즈 공개·Pages 게시가 성공했다.
- 공개 자산 7개를 내려받아 크기와 GitHub SHA256 digest를 대조했고,
  `SHA256SUMS.txt` 6개 항목과 업데이트 피드의 제품 ID·버전·크기·SHA1/SHA256이 일치했다.
  설치 파일은 14,149,145 bytes,
  SHA256 `841f2160e099c1d2173ab3435d9122ed1e524b2a7154f423be20d7e87d2d1fa7`다.
  포터블 manifest의 `NyatiDraw` / `0.1.0-alpha.17` / `nyatidraw.exe`, 라이선스·Lucide 고지도 확인했다.
- [공개 웹 검증](measurements/quick-draw-input.md#alpha17-공개-웹-확인)에서 실제 PNG 복사·붙여넣기,
  내보내기 픽셀 일치, NTDR의 별도 프로세스 native/web 재열기를 확인했다.
  웹 본체·Worker·연동 가이드 해시도 Pages 산출물과 일치했다.
- 최초 공개 `release.json`은 릴리즈 workflow 완료 뒤에도 alpha.16을 반환했다.
  릴리즈 Pages 산출물에는 alpha.17이 들어 있었다.
  검증 기록 커밋 `79b7c18`의 [홈페이지 재게시](https://github.com/nyabia/nyatidraw/actions/runs/36298678140)
  성공 후 기본 `release.json` URL과 실제 Edge 다운로드 버튼에서 alpha.17 설치 링크를 확인했다.
  기존 태그와 릴리즈 자산은 교체하지 않았다.
- 사용자 작품과 설치본은 변경하지 않았다. 실제 펜·터치·iPad Safari·Misskey 서버 첨부·
  설치 업데이트는 미검증이다. [릴리즈 노트](releases/0.1.0-alpha.17.md)의 제한을 유지한다.

## alpha.16 배포 확인

- 소스 `60b89e7`, 태그 `v0.1.0-alpha.16`.
  [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/36291316998)와
  [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/36291316843)의
  검증·release 빌드·패키징·사전 릴리즈 공개·Pages 게시가 성공했다.
- 공개 자산 7개의 크기와 GitHub SHA256 digest, `SHA256SUMS.txt`의 6개 항목,
  업데이트 피드의 제품 ID·버전·크기·SHA1/SHA256을 실제 다운로드와 대조했다.
  설치 파일은 14,137,229 bytes,
  SHA256 `37857e8274221ac804454aa84b6eabec7270754b42c760ade49aa4bd269ef2a7`다.
  포터블 manifest의 `NyatiDraw` / `0.1.0-alpha.16` / `nyatidraw.exe`와 라이선스·Lucide 고지도 확인했다.
- [공개 웹 검증](measurements/web-integration.md)에서 iframe·popup PNG 반환과
  실제 다운로드 NTDR의 별도 프로세스 재열기, native/web artwork root 일치를 확인했다.
  공개 웹 본체·Worker·SDK의 SHA256도 Pages 산출물과 일치했다.
- 최초 공개 `release.json`은 alpha.15를 반환했다.
  [홈페이지 재게시](https://github.com/nyabia/nyatidraw/actions/runs/36292354433) 성공 후
  기본 `release.json` URL과 실제 Edge의 다운로드 버튼에서 alpha.16 설치 링크를 확인했다.
  기존 태그와 릴리즈 자산은 교체하지 않았다.
- 사용자 작품과 설치본은 변경하지 않았다. 실제 iPad Safari·물리 펜·설치 업데이트는
  미검증이며, [릴리즈 노트](releases/0.1.0-alpha.16.md)의 제한을 유지한다.

## alpha.15 배포 확인

- 소스 `c909455`, 태그 `v0.1.0-alpha.15`.
  [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/36097401451)가 성공했다.
  [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/36097401374)의
  검증·release 빌드·패키징·사전 릴리즈 공개가 성공했다.
- [공개 릴리즈](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.15)의
  자산 7개를 내려받아 GitHub SHA256 digest와 크기 7/7, `SHA256SUMS.txt`의 6개 항목을
  확인했다. 설치 파일은 14,132,538 bytes,
  SHA256 `00f8cb27b0ee2ee94d1dfc1967bba5e7bea2fa0a5bfaea293eedcb1013f50f98`다.
  전체 업데이트 패키지는 9,651,002 bytes,
  SHA256 `ddd83eba45021484ea0c3d9fe7ac808c78d06e3f58216f9eb60719240493d25c`다.
  피드의 제품 ID·버전·크기·SHA1/SHA256과 실제 파일이 일치했고, 포터블 manifest의
  `NyatiDraw` / `0.1.0-alpha.15` / `nyatidraw.exe` 및 라이선스·타사 고지도 확인했다.
- 릴리즈 workflow의 Pages 게시까지 성공했고 산출물의 `release.json`은 alpha.15다.
  최초 공개 URL과 실제 브라우저의 설치 버튼은 이전 alpha.14를 반환했다.
  검증 기록 커밋 `4ab032f`의
  [홈페이지 재게시](https://github.com/nyabia/nyatidraw/actions/runs/36098865106) 성공 후
  기본 `release.json` URL과 실제 Edge의 설치 버튼에서 alpha.15 설치 링크를 확인했다.
  기존 태그 및 릴리즈 자산은 교체하지 않았다.
- [웹 게시](https://github.com/nyabia/nyatidraw/actions/runs/36097401358)가 성공했다.
  공개 웹 본체 WASM SHA256은
  `94ead639da565388799116e618936f234063b1b2f0b73db6094b8bf6794a21b0`,
  Worker는 `a6f0711b5d9bf29381f37b3db4a7a7bccd80221ce045fbeab6086f36ff90672b`로
  각각 Pages CI 산출물과 일치했다.
- 격리 Edge에서 선택 기본 차단/입력란 허용, 2B/17px/63% 설정 후 펜 전환과
  프로세스 재시작, 연필 복귀 시 값 복원을 확인했다. 공개 웹에서 획을 만든 `.ntdr`을
  실제 내려받아 별도 native probe로 열었고 native/web artwork root가 일치했다.
- [릴리즈 노트](releases/0.1.0-alpha.15.md)에 실제 iPad Safari·물리 펜·desktop 창의
  Save/Save As 재시험·설치 업데이트는 미검증으로 명시했다. 사용자 작품과 설치본은 변경하지 않았다.

## alpha.14 배포 확인

- 소스 `a871c3a`, 태그 `v0.1.0-alpha.14`.
  [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/35979492861)의
  테스트·Clippy·release 빌드가 성공했다.
  [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/35979493070)의
  검증·release 빌드·패키징·사전 릴리즈 공개도 통과했다.
- [공개 릴리즈](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.14)의
  7개 자산을 내려받아 GitHub SHA256 digest 7/7과 `SHA256SUMS.txt`의 6개 항목을 확인했다.
- 설치 파일은 14,132,192 bytes,
  SHA256 `58107836cc4ff54f6cbb362df9f3566aa944d351faa68a2451cf227d64d983ca`.
  전체 업데이트 패키지는 9,650,656 bytes,
  SHA256 `8bf6b21437b3da4733823ac0d0a3290c5a447e5c6ea85ff0d0b107357906f4fe`.
- 피드의 패키지 SHA1/SHA256·길이와 실제 파일이 일치했다. 피드와 포터블의
  `current/sq.version`은 `PackageId=NyatiDraw`, `Version=0.1.0-alpha.14`,
  채널 `nyatidraw-alpha`, 실행 파일 `nyatidraw.exe`다. 포터블의 실행 파일·라이선스·
  타사 고지도 확인했다. 설치/업데이트 설치는 실행하지 않았고 로컬 설치본은 그대로다.
- [공용 웹 편집 공개 검증](web-support.md#alpha14-공용-편집-공개-검증)에서 변형 후 도구 전환,
  실제 NTDR 다운로드·native/web 타일 일치·별도 브라우저 프로세스 복구를 확인했다.
  공개 웹 본체·Worker WASM의 해시도 Pages CI 산출물과 일치했다.
- [릴리즈 노트](releases/0.1.0-alpha.14.md)에 실제 펜·정상 종료·설치 업데이트 등
  미검증 항목을 명시했다. 공개 확인을 하드웨어 검수로 확대하지 않는다.
- 릴리즈 workflow의 Pages 빌드·게시도 성공했으며 산출물의 `release.json`은 alpha.14다.
  최초 공개 URL 조회는 이전 alpha.13을 반환했다. 검증 기록 커밋 `ab09900`의
  [홈페이지 재게시](https://github.com/nyabia/nyatidraw/actions/runs/35981412039) 성공 후,
  기본 `release.json` URL과 실제 브라우저의 설치 버튼에서 alpha.14 설치 링크를 확인했다.
  기존 태그·릴리즈 파일은 이동하거나 교체하지 않았다.

## alpha.13 배포 확인

- 소스 `68be12c`, 태그 `v0.1.0-alpha.13`.
  [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/35602111189)는 성공했다.
  [릴리즈 작업](https://github.com/nyabia/nyatidraw/actions/runs/35602111516)의 전체 기능
  테스트·Clippy·release 빌드·패키징·사전 릴리즈 공개도 통과했다.
- [공개 릴리즈](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.13)의
  7개 자산을 내려받아 GitHub SHA256 digest 7/7과 `SHA256SUMS.txt`의 6개 항목을 확인했다.
- 설치 파일은 14,106,404 bytes,
  SHA256 `17a56f516d2cc002a89a32eaf9323e28a447d23532d8cbd9d3e5e72a520caa49`.
  전체 업데이트 패키지는 9,624,868 bytes,
  SHA256 `a0379835043ee49c5bbdf8c5d92d7d6643925ccc9f259dd129de11c6bdf346fe`.
- 피드와 포터블 내부 `sq.version`은 `PackageId=NyatiDraw`, `Version=0.1.0-alpha.13`,
  채널 `nyatidraw-alpha`, 실행 파일 `nyatidraw.exe`다. 포터블은 실행 파일·두 라이선스와
  타사 고지를 포함하며 UI CSS/JS는 실행 파일에 내장한다. 이번 설치·업데이트 설치는
  실행하지 않았고 로컬 설치본은 그대로다.
- 웹 공개판 Worker 저장, 실제 NTDR 다운로드, native/web 재열기, 격리 Edge 프로세스
  재시작 복원을 확인했다. [웹 검증 기록](web-support.md#worker-공개-배포-확인) 참고.
  실제 펜과 대형 작품 장시간 사용을 검증한 것으로 확대하지 않는다.
- 홈페이지 다운로드 정보는 최초 공개 확인에서 이전 버전을 반환했다. 배포 산출물에는
  alpha.13이 들어 있었으며, 검증 기록 커밋 `3d7c3ae`의
  [Website 재배포](https://github.com/nyabia/nyatidraw/actions/runs/35604418070) 성공 후
  정상 공개 `release.json`에서 alpha.13과 해당 설치 URL을 확인했다. 기존 태그와
  릴리즈 파일은 이동·교체하지 않았다. 노트 링크 수정으로 생긴 중복 대기 작업은 취소했다.

## 자동화 범위

- `Windows CI`: PR/main의 코드 변경에서 기존 핵심 테스트, fmt, Clippy, GPUI release 빌드.
- `Website`: 홈페이지 변경과 Windows 릴리스 성공 후 `main`에서 Pages를 갱신한다.
  실행 파일은 Releases에서 받는다.
- `Windows release`: `v0.1.28` 형태의 태그 push로
  검증→GPUI release 빌드→설치 파일/업데이트 피드 생성→파일 업로드→
  GitHub 최신 릴리스 공개→Pages 다운로드 링크 갱신까지 진행한다.
  업로드 중에만 초안을 사용하며, 성공하면 별도 승인 없이 공개한다.
  테스트·빌드·패키징·업로드 실패 시 공개 단계로 진행하지 않는다.
  일반 main push는 Windows 설치판을 배포하지 않는다. 웹·공용 코드·사이트 경로 변경은
  Website workflow를 통해 웹판과 문서를 게시한다.

태그 push가 배포 승인이다. 아래 설치 확인과 버전별 필수 수정은 **태그 생성 전**에 끝낸다.
CI 성공만으로 설치·실제 펜·GUI 검증을 대신하지 않는다.
수동 실행도 기존 버전 태그를 ref로 지정해야 하며, 브랜치에서 실행하면 실패한다.
예: `gh workflow run release.yml --ref v0.1.28`.
버전 입력으로 main의 코드를 임의의 새 태그에 배포하는 경로는 제공하지 않는다.
이 workflow 변경이 포함된 커밋에 새 태그를 만들어야 새 동작이 적용된다.

기존 릴리스/첨부 파일을 자동 덮어쓰거나 기존 태그를 이동하지 않는다.
업로드 실패로 초안이 남으면 파일과 실행 로그를 확인한 뒤 복구 여부를 판단한다.
이미 공개된 버전은 그대로 두고 수정본에 새 버전을 부여한다.
릴리스 공개 후 Pages만 실패한 경우 `Website`를 수동 재실행한다. 릴리스를 다시 만들지 않는다.

모든 workflow는 GitHub 기본 실행 환경을 사용한다. 외부 PR은 읽기 권한이며 배포하지 않는다.
집 머신 runner, 유료 대형 runner, 상시 서버, 매 커밋 바이너리 보관은 사용하지 않는다.
Windows, Linux, macOS, 웹 편집기와 복구 Worker는 최신 Rust stable로 빌드한다.
Windows 패키징은 Velopack SDK/packager 1.2.161을 사용한다.
두 웹 모듈의 바인딩은 `wasm-bindgen-cli-support 0.2.130`로 생성한다.

## 로컬 패키징

```powershell
./tools/build-dev.ps1
./tools/package-release.ps1 -Version 0.1.28
```

패키징에는 .NET 8 이상이 필요하지만 앱 사용자에게 .NET SDK를 요구하지 않는다.
Visual Studio의 C++ x64 재배포 구성 요소가 필요하다. 설치판·포터블·업데이트 패키지 모두
`nyatidraw.exe` 옆에 해당 Redist의 `vcruntime140.dll`을 포함한다. 시스템 폴더에는 설치하지 않는다.
산출물은 `target/releases/<version>/`에 두며 같은 버전의 기존 산출물을 덮어쓰지 않는다.
배포 대상은 해당 폴더 바로 아래의 파일이다. `stage/`는 포장 전 중간 결과다.

웹 공개 산출물은 `tools/build-web.ps1`로 만든 GPUI 앱과 복구 Worker를
`tools/build-site.ps1 -RequireWeb`로 함께 조립한다. Pages 편집기 주소는 `draw/`다.
홈페이지 설치 링크는 공개 릴리즈에서 생성한 `release.json`을 읽어 표시한다.

## 태그 생성 전 확인

1. 설치 파일에서 시작 메뉴 실행과 새 그림·PNG/ntdr 열기를 확인한다.
2. 그리기→Save→정상 종료→별도 프로세스 재실행으로 작품과 PNG를 확인한다.
3. 이전 설치판에서 새 버전 다운로드→저장 후 업데이트→기존 작품 재열기를 확인한다.
4. 오프라인/잘못된 다운로드/저장 실패 시 현재 앱이나 작품을 잃지 않는지 확인한다.
5. 검증 결과, 지원 범위, 알려진 제한을 문서에 기록하고 필수 수정을 완료한 커밋에 태그를 단다.
6. 태그를 push한 뒤 릴리스 workflow의 공개·Pages 갱신 성공과 다운로드 대상을 확인한다.
   `GITHUB_TOKEN`이 만든 릴리스 이벤트 대신 Windows 릴리스 작업의 성공으로 `main`의 Website 작업을 시작한다.

아래는 초기 알파판 당시의 점검 목록이며 현재 미구현 목록이 아니다.
당시 다음 버전 태그 전 필수 작업: NTDR 용량 개선, 투명 래스터 한 장으로 새 문서 시작,
NyatiDraw 로고, Alpha 별도 설치 정체성 제거, 사이드바 폭 조절.
브러시 크기 직접 입력도 당시 보류 항목이었다. 현재 입력은 지원한다.
이 목록은 수동 출하 점검이며 CI가 자동 판정하지 않는다.
[구현 진행 및 미검증 항목](status-feedback-2026-09-08.md)을 확인한다.

새 설치 제품 ID/표시명은 `NyatiDraw`이며 설치 실행파일은
`%LOCALAPPDATA%\NyatiDraw\current\nyatidraw.exe`이다. 개발 단계 이름을 설치 경로에 넣지 않는다.
배포 설치파일은 `NyatiDraw-win-Setup.exe`다. GPUI 빌드 산출물은 패키징 stage에서 `nyatidraw.exe`로 넣는다.
기존 `NyatiDraw.Alpha` 설치·레지스트리·기본 파일 연결은 자동으로 제거하거나 승계하지 않는다.
기존 설치를 지우고 새 설치로 전환하는 실제 작업은 별도로 사용자가 선택한다.

제품 `NyatiDraw`는 기존 설치본과 호환되도록 버전 표기에서 알파를 뺀 후에도 `nyatidraw-alpha` 업데이트 채널을 유지한다.
이미 배포된 구 Alpha updater가 다른 제품 ID를 검사하지 않으므로 기존 `alpha` 피드와
분리해 잘못된 교차 업데이트를 차단한다. 새 updater는 원격/캐시 패키지의 제품 ID도 검증한다.
산출물은 `releases.nyatidraw-alpha.json`, `assets.nyatidraw-alpha.json`을 포함한다.
처음에는 전체 패키지를 내려받으며
차등 업데이트는 최적화 범위로 남긴다. 실행 중인 앱을 강제 종료해 교체하지 않는다.
업데이트 버튼은 Save를 먼저 접수하고, writer/export가 정상 종료된 뒤에만
Velopack에 적용을 요청한다. 업데이트 후 현재 프로젝트 경로를 다시 전달한다.

패키지의 체크섬은 Windows 게시자 코드 서명과 별개다. 현재 유료 서명 서비스를
설정하지 않았으며, 경고 없는 설치를 보장하지 않는다. 프로젝트는 MIT OR Apache-2.0
이중 라이선스다. 배포 폴더에는 두 라이선스 전문과 수집한 타사 라이선스 고지를 포함한다.
alpha.3은 라이선스 결정 전에 패키징했으므로 두 전문은 Release의 별도 첨부로 제공하며,
다음 패키징부터 설치 파일에도 포함한다.

## 현재 실측 증거

### alpha.12 게시 완료

`067efd0` / `v0.1.0-alpha.12`를 게시했다.
[Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/35540593787)와
[릴리스·Pages](https://github.com/nyabia/nyatidraw/actions/runs/35540593976)가 모두 성공했다.
[공개 릴리스](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.12)에서 받은
6개 산출물의 SHA-256을 체크섬 목록과 대조했다. 설치 파일은 14,057,445 bytes,
전체 업데이트 패키지는 9,575,909 bytes다. 업데이트 피드의 제품 ID/버전/크기/SHA-1/SHA-256,
Portable의 실행 파일·CSS·라이선스도 확인했다. 홈페이지 HTTP 200과 live `release.json`이
alpha.12 설치 파일을 가리키는 것을 확인했다. 설치 실행이나 로컬 설치판 교체는 하지 않았다.

실사용 중 발견된 빈 획 실패·오류 후 종료 불가·저배율 타일 한도와 펜/설정 복원 보수를
사용자가 릴리즈까지 요청했다. 최신 PNG를 종료 때 자동 예약하는 경로도 함께 보수했다.
전체 핵심 검사와 새 프로세스 재열기, 도구 설정/Save As, PNG 실패의 별도 처리 검사를 통과했다.
Windows 릴리즈 창과 RTX 3080 Vulkan/DirectX 12 readback 증거는
[요청별 검증](sprints/pen-session-reliability.md)에 기록한다.

실사용 작품 사본은 무손실 root 목록 압축과 안전한 일회성 재구성으로
39,456,768 → 8,712,192 bytes가 됐다. 128 history/129 cursor의 타일·레이어·페이지와
모든 정규화 레코드를 재열기 검증했고, 원본은 변경하지 않았다.
[저장 용량 진단](storage-size-diagnosis.md)과
[호환성 결정](decisions/ADR-0058-compressed-root-storage.md)을 따른다.

이번 로컬 설치·업데이트 설치와 실제 펜 검수는 하지 않는다. 설치본과 사용자 작품을
자동 교체하지 않고, [변경 내용과 남은 검수](releases/0.1.0-alpha.12.md)를 기준으로
알파 배포한다. 태그 push만으로 완료라고 보고하지 않는다.

### alpha.11 릴리스 후보

캔버스 프리셋과 누적 배율 설정을 사용자가 배포 요청했다. 로컬 기존 핵심 테스트 전체·fmt·
workspace Clippy·DX 릴리즈 빌드와 캔버스 크기/작품 history 원자성 검사를 통과했다. Windows 릴리즈
창에서 프리셋·누적 배율·직접 입력·설정창 되돌리기·가로세로 교환과 취소를 확인했다.
임시 그림을 2160×3840으로 변경한 뒤 작품 Undo/Redo, 저장·프로세스 종료·재열기를
검증했고, 기존 획의 content root 및 재열기 후 재출력 PNG의 크기·SHA-256이 유지됐다.

이번 버전의 설치·업데이트 설치와 물리 펜·다른 DPI 검수는 수행하지 않았으며 로컬
설치본은 교체하지 않는다. [변경 내용과 검증 범위](releases/0.1.0-alpha.11.md)를
배포 근거로 사용한다.

### alpha.10 릴리스 후보

자체 2H/2B 연필과 UX 수정 묶음을 사용자가 배포 요청했다. 로컬 핵심 검사·Clippy·DX
릴리즈 빌드, GPU/CPU 비교, 별도 프로세스 저장·재열기를 확인했다. Windows 릴리즈 창에서는
두 연필 획·최근색·스포이트 확정·선택 아이콘·레이어 불투명도 Undo/Redo를 확인했고,
프로세스 재시작 후 그림·불투명도 및 재출력 PNG가 동일했다.

이 버전의 설치판 교체·업데이트 설치는 수행하지 않았다. 버블 접촉 중 표시와 추종 감각,
Alt/취소의 전체 조합·물리 펜·다른 DPI 검수는 남긴 채 알파로 배포한다.
[변경 내용과 호환성 주의](releases/0.1.0-alpha.10.md),
[요청별 검증 목록](sprints/ux-feedback-checklist.md)을 배포 근거로 사용한다.

### alpha.8 릴리스 후보

로컬 alpha.8 전달 후 사용자가 릴리스를 요청했다. alpha.6~8 로컬 설치 갱신과 실제 설치
경로의 실행 파일 해시 일치를 확인했다. alpha.8에서 확인용 사본을 열었고 원본은
수정하지 않았다. 기존 파일 사본의 일회성 재압축은 1,978,368→253,952바이트였으며
별도 프로세스 재열기와 보관 히스토리 검증을 통과했다. 포인터 드래그는 Edge
임시 화면에서 위/아래/그룹 이동 및 취소를 검증했다. 설치 WebView2의 실물 펜
드래그와 다양한 하드웨어 환경까지 검증한 것은 아니다.
[릴리스 변경 내용과 제한](releases/0.1.0-alpha.8.md)을 배포 노트로 사용한다.

### 2026-09-08 alpha.4 로컬 후보 — 설치 수용 완료, 아직 미게시

Save As, activation 종료, 파일 연결 소유권 변경의 핵심 검사와 DX release 빌드,
scratch export/recovery·durability 실행 및 실제 저장 대화상자/별도 프로세스 verifier를
통과했다. [전체 실행 기록](status-plan-2026-09-08.md)에 범위와 해시를 기록했다.
산출물은 `target/releases/0.1.0-alpha.4/`에 있고 두 라이선스 전문과 타사 고지를 포함한다.

Codex에서 실행한 설치·업데이트·제거는 파일 시스템 리디렉션 내부에서 성공했다.
외부 WMI에는 일반 설치 경로의 실행 파일이 없고, Codex LocalCache에만 있었다.
실제 사용자 registry의 Open With 명령은 일반 경로를 가리키므로 그 성공만으로는
탐색기 실행 성공이 아니었다. 이후 사용자 확인을 받고 외부 탐색기에서 Setup을 실행했다.
일반 설치 경로의 파일을 WMI로 확인했고, PNG와 NTDR의 Open With 모두 일반 설치판으로
열렸다. paired history/off-page 타일 표시와 Save·정상 종료·별도 verifier의 원본/history/
PNG bytes 보존 검증을 통과했다. PNG 기본 앱과 기존 개발판 NTDR 기본 연결은 유지됐다.
업데이트/제거/재설치 사이클의 앞선 증거는 Codex 리디렉션 환경에 한정한다.
현재 태그/Release 게시/홈페이지 다운로드 전환은 하지 않았다.

### alpha.3 기존 기록과 증거 한계

아래는 당시 실행 기록이다. 09-08에 확인한 Codex 경로 리디렉션 때문에 과거 로컬 설치
역시 일반 탐색기/깨끗한 Windows 설치를 입증한다고 볼 수 없다. GitHub CI·다운로드·
내용 hash·실행 프로세스의 저장/업데이트 결과와 일반 OS 설치 증거를 구별한다.

2026-09-06 `b65892f`의 [Windows CI](https://github.com/nyabia/nyatidraw/actions/runs/34016306285)가
GitHub Windows runner에서 기존 테스트·Clippy·release 빌드까지 통과했다.
[Website 배포](https://github.com/nyabia/nyatidraw/actions/runs/34016306291) 성공 후
공개 홈페이지 HTTP 200과 문서 제목을 확인했다.

2026-09-06 `f602bf7`의 [Windows alpha release](https://github.com/nyabia/nyatidraw/actions/runs/34017520413)는
기존 핵심 테스트·fmt·Clippy·DX release 빌드·패키징·Release 초안 업로드까지 통과했다.
[0.1.0-alpha.3](https://github.com/nyabia/nyatidraw/releases/tag/v0.1.0-alpha.3)을 게시했다.
설치 파일은 12,851,581 bytes, 업데이트 전체 패키지는 8,390,013 bytes다.

- Windows 11 x64의 이 개발 머신에서 alpha.1/alpha.2 설치와 기본 그림의 저장·종료·재열기를 확인했다.
  GitHub 산출물 alpha.3 설치 파일도 종료 코드 0으로 설치됐다. 시작 메뉴 바로가기를 생성한다.
- 게시 전에는 초안에서 받은 패키지를 기존 alpha.2의 패키지 폴더에 준비하여 적용 경로를 확인했다.
  PNG 목적지를 검증용 빈 디렉터리로 막으면 저장 확인 창을 표시하고 alpha.2가 유지됐다.
  프로젝트는 저장됐으며, 방해물을 별도 검증 폴더로 보존 이동하고 PNG를 복원한 뒤
  ‘프로젝트 다시 열기’와 ‘저장 후 업데이트’로 alpha.3 적용/재시작에 성공했다.
- 게시 후 alpha.2를 다시 설치하여 새 패키지가 없는 상태에서 실행했다.
  앱의 인증 없는 GitHub 소스가 alpha.3을 실제로 내려받고 준비 상태를 표시했다.
  다운로드 SHA256은 피드와 동일한 `e722d33b34e27b33f7cf623a5d1ec09f90bf6dd6dbdbafc6f87166dc5720cbd8`.
  저장 후 업데이트로 다시 alpha.3이 실행됐고, 한글/공백을 포함한 현재 프로젝트 경로가 전달됐다.
- 업데이트 전후 프로젝트 내용 root는
  `ffb174f805a9da89f226223d3370fdb0cfe19dfd7b80393427da1272eaf03f33`으로 같았다.
  PNG SHA256은 `7dcb436606b18e15e05fdff8be554269c80754392ba80127db536f0758068dff`로 유지됐다.
- 별도 SDK 실행 검증은 통신 거부와 동일 크기 손상 패키지를 거부했고 설치 manifest를 보존했다.
  앱 프로세스에 임시 프록시를 주는 전체 UI 통신 실패 검증은 실행 정책에 차단되어 수행하지 못했다.

원본 로그/해시는 `target/public-alpha-acceptance/`에 있으며 Git에는 포함하지 않는다.
개발 도구나 WebView2가 없는 깨끗한 Windows 머신, 전원 차단 중 업데이트, 실제 펜·고주사율,
탐색기 Open With는 미검증이다. 이 결과를 해당 환경의 증거로 확대하지 않는다.

Pages 배포는 `main`에서 실행한다. 태그 작업의 성공을 `workflow_run`으로 받아 다운로드 링크를 갱신하므로 버전 태그에 Pages 환경 권한을 부여할 필요가 없다. 수동으로 릴리스를 철회하거나 자산을 바꾼 경우에는 `main`의 `Website`를 다시 실행한다.

## 간단한 의존성 점검

2026-09-06 cargo-deny **0.20.2**, `cargo deny check`, `deny.toml`의 Windows x64 /
all-features 범위로 점검했다. 라이선스와 출처 검사는 통과했다.
전체 종료 코드는 1이며, 검출된 advisory는 아래 유지보수 중단 2건이다.

- `derivative 2.2.0` (Velopack 경유): [RUSTSEC-2024-0388](https://rustsec.org/advisories/RUSTSEC-2024-0388)
- `paste 1.0.15` (그래픽/이미지 의존성 경유): [RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436)

이번 Windows 의존성 그래프에서 취약점 advisory는 검출되지 않았다. 중복 버전 경고는
33건이었다. 가벼운 현황 점검으로 남기며 예외로 숨기거나 의존성을 교체하지 않았다.
원본 결과는 `target/public-alpha-tools/cargo-deny-summary.txt`에 있다.
