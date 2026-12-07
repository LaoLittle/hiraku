#!/usr/bin/env bash
set -euo pipefail

# Build Hiraku for iOS device (default) or iOS Simulator into target/hiraku_build/ios.
# Usage:
#   ./hiraku_app/ios/build_ios.sh [device|simulator] [--profile app-release|dev] [--version 0.1.6] [--build-number 1]

MODE="device"
PROFILE="app-release"
VERSION_NAME=""
BUILD_NUMBER="1"

while [[ $# -gt 0 ]]; do
  case "$1" in
    device|simulator)
      MODE="$1"
      shift
      ;;
    --profile)
      PROFILE="$2"
      shift 2
      ;;
    --version)
      VERSION_NAME="$2"
      shift 2
      ;;
    --build-number)
      BUILD_NUMBER="$2"
      shift 2
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
IOS_BUILD_ROOT="$REPO_ROOT/target/hiraku_build/ios"

if [[ -z "$VERSION_NAME" ]]; then
  VERSION_NAME="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO_ROOT/Cargo.toml" | head -n 1)"
  VERSION_NAME="${VERSION_NAME:-0.1.0}"
fi

if [[ "$MODE" == "simulator" ]]; then
  RUST_TARGET="aarch64-apple-ios-sim"
  SDK="iphonesimulator"
  DESTINATION="generic/platform=iOS Simulator"
else
  RUST_TARGET="aarch64-apple-ios"
  SDK="iphoneos"
  DESTINATION="generic/platform=iOS"
fi

if [[ "$PROFILE" == "dev" ]]; then
  CARGO_PROFILE_DIR="debug"
  XCODE_CONFIG="Debug"
  CARGO_PROFILE_ARGS=()
else
  CARGO_PROFILE_DIR="$PROFILE"
  XCODE_CONFIG="Release"
  CARGO_PROFILE_ARGS=(--profile "$PROFILE")
fi

echo "==> Building libhiraku_app.a ($RUST_TARGET, profile=$PROFILE)"
(
  cd "$REPO_ROOT"
  export IPHONEOS_DEPLOYMENT_TARGET="16.0"
  cargo build ${CARGO_PROFILE_ARGS[@]+"${CARGO_PROFILE_ARGS[@]}"} -p hiraku-app --target "$RUST_TARGET" --lib
)

LIB_DIR="$IOS_BUILD_ROOT/lib/$SDK"
mkdir -p "$LIB_DIR"
cp "$REPO_ROOT/target/$RUST_TARGET/$CARGO_PROFILE_DIR/libhiraku_app.a" "$LIB_DIR/libhiraku_app.a"

echo "==> Generating Xcode project via xcodegen"
(
  cd "$SCRIPT_DIR"
  xcodegen generate --spec project.yml --project "$IOS_BUILD_ROOT"
)

DERIVED_DATA="$IOS_BUILD_ROOT/DerivedData"
echo "==> Building Hiraku.app ($SDK, config=$XCODE_CONFIG)"
xcodebuild \
  -project "$IOS_BUILD_ROOT/Hiraku.xcodeproj" \
  -scheme Hiraku \
  -configuration "$XCODE_CONFIG" \
  -sdk "$SDK" \
  -destination "$DESTINATION" \
  -derivedDataPath "$DERIVED_DATA" \
  MARKETING_VERSION="$VERSION_NAME" \
  CURRENT_PROJECT_VERSION="$BUILD_NUMBER" \
  CODE_SIGNING_ALLOWED=NO \
  CODE_SIGNING_REQUIRED=NO \
  CODE_SIGN_IDENTITY="" \
  build

APP_PATH="$DERIVED_DATA/Build/Products/${XCODE_CONFIG}-${SDK}/Hiraku.app"
if [[ ! -d "$APP_PATH" ]]; then
  echo "Expected app bundle not found at $APP_PATH" >&2
  exit 1
fi

if [[ "$MODE" == "device" ]]; then
  STAGE_DIR="$IOS_BUILD_ROOT/ipa_stage"
  IPA_PATH="$IOS_BUILD_ROOT/hiraku-app-ios-arm64.ipa"
  rm -rf "$STAGE_DIR" "$IPA_PATH"
  mkdir -p "$STAGE_DIR/Payload"
  cp -R "$APP_PATH" "$STAGE_DIR/Payload/Hiraku.app"
  (
    cd "$STAGE_DIR"
    zip -qry "$IPA_PATH" Payload
  )
  echo "==> Built unsigned IPA: $IPA_PATH"
else
  echo "==> Built Simulator app: $APP_PATH"
fi
