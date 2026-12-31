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

두 스크립트는 [준비 단계](prepare-vendor.sh)에서 원본 패키지의 SHA-256을 확인하고 `vendor/`에 iOS 변경을 적용한다. [Cargo 설정](cargo-ios.toml)은 이 빌드에만 사용한다. 일반 데스크톱 및 웹 빌드는 이 단계를 건너뛴다.

## 저장 확인

임시 그림에서 획을 그린 직후 **새 그림**으로 전환한다. 새 캔버스가 지정 크기의 빈 그림인지 확인한 후 원본을 다시 열어 마지막 획과 실행 취소를 확인한다. 실제 Pencil의 압력과 터치 입력은 실기에서 확인한다.
