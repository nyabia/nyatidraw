# iPad용 개발 빌드

iPadOS 17 이상을 대상으로 한다. macOS에서 Xcode와 iOS SDK, Rust stable을 준비한 후 저장소 루트에서 실행한다.

## 실기

```sh
rustup target add aarch64-apple-ios
sh ios/build-ipad.sh
open ios/NyatiDraw.xcodeproj
```

Xcode에서 서명 팀과 연결된 iPad를 선택하고 실행한다. Xcode 프로젝트는 `target/aarch64-apple-ios/ipad/nyatidraw`를 앱에 넣고 서명한다. Rust 소스를 수정했다면 실행 전에 빌드 스크립트를 다시 호출한다.

## Apple Silicon 시뮬레이터

Xcode에서 iPad 시뮬레이터를 시작한 뒤 실행한다.

```sh
rustup target add aarch64-apple-ios-sim
sh ios/package-simulator.sh
xcrun simctl install booted target/aarch64-apple-ios-sim/ipad/NyatiDraw.app
xcrun simctl launch booted dev.nyatidraw.app
```

편집기 글꼴은 웹과 같은 [IBM Plex Sans](../crates/editor-gpui/assets/IBM-Plex-LICENSE.txt)를 사용한다. 시스템 글꼴을 찾지 못하는 기기에서도 초기 화면이 열리도록 GPUI Kit 초기화 전에 함께 제공한 글꼴을 등록한다.

두 스크립트는 [준비 단계](prepare-vendor.sh)에서 원본 패키지의 SHA-256을 확인하고 `vendor/`에 iOS 변경을 적용한다. [Cargo 설정](cargo-ios.toml)은 이 빌드에만 사용한다. 일반 데스크톱 및 웹 빌드는 이 단계를 건너뛴다.

## macOS에서 서명 없이 확인하기

GitHub Actions의 **Desktop CI → Run workflow**에서 **Build only the iPad device and simulator applications**를 고른다. 명령행에서는 `gh workflow run ci.yml --ref main -f ipad=true`로 실행한다. 기기용 실행 파일을 링크하고 서명하지 않은 앱을 조립한 뒤 시뮬레이터용 앱을 별도로 빌드한다. 설치된 iPad 런타임이 있으면 실행 화면을 `ipad-simulator-preview`로 하루 동안 보관한다.

## 펜과 저장 확인

Apple Pencil로 버튼을 짧게 누르고, 손가락으로 목록을 빠르게 넘겨 관성 스크롤이 남아 있을 때 펜으로 버튼을 누르거나 캔버스에 획을 그린다. 목록이 멈추면서 첫 탭이나 첫 획이 한 번만 전달되어야 한다. 손가락으로 관성 스크롤을 멈출 때는 기존대로 버튼이 눌리지 않아야 한다. 획을 그릴 때 한 번의 이벤트에 들어 있는 중간 위치와 필압은 시간순으로 한 번씩 처리한다. 일반 터치와 펜은 기존 편집기와 같은 도구를 사용한다. 시뮬레이터의 마우스 입력으로는 펜촉의 위치, 필압, 기울기나 터치 인식을 검증할 수 없다.


임시 그림에서 획을 그린 직후 **새 그림**으로 전환한다. 새 캔버스가 지정 크기의 빈 그림인지 확인한 후 원본을 다시 열어 마지막 획과 실행 취소를 확인한다. 실제 Pencil의 압력과 터치 입력은 실기에서 확인한다.
