"""CLI for analyzing, converting, and deploying games with Galaapk."""
from __future__ import annotations

import argparse
import json
import sys
from dataclasses import asdict

from galaapk.errors import PorterError
from galaapk.pipeline import (
    DEFAULT_KEYSTORE,
    DEFAULT_TEMPLATE,
    OUTPUT_MODES,
    ConversionConfig,
    analyze_game,
    classify_exception,
    deploy_apk_to_device,
    probe_connected_devices,
    run_conversion,
)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("game_dir", help="Original game directory or a file inside it")
    parser.add_argument("--mode", choices=OUTPUT_MODES, default="apk")
    parser.add_argument("--name", default="", help="App display name")
    parser.add_argument("--package", default="", help="Android package name")
    parser.add_argument("--icon", default="", help="Custom app icon")
    parser.add_argument("--font", default="", help="Custom font")
    parser.add_argument("--output", default="", help="Output APK path")
    parser.add_argument("--template", default=DEFAULT_TEMPLATE, help="Hiraku Android template APK")
    parser.add_argument("--keystore", default=DEFAULT_KEYSTORE, help="APK signing key directory")
    parser.add_argument("--abi", nargs="+", help="Android ABIs to keep")
    parser.add_argument("--orientation", choices=("sensorLandscape", "auto"))
    parser.add_argument("--controls", choices=("standard", "rpg_slg"), default="standard")
    parser.add_argument("--script-encoding", default="", help="Override source text encoding")
    parser.add_argument("--inspect-only", action="store_true", help="Report engine, encodings and compatibility")
    parser.add_argument("--deploy", action="store_true", help="Install and start the resulting APK")
    parser.add_argument("--device", default="", help="ADB serial for deployment and device profile")
    args = parser.parse_args()

    try:
        analysis = analyze_game(args.game_dir) if args.inspect_only else None
        if args.inspect_only:
            info = analysis.game_info
            print(json.dumps({
                "name": info.name,
                "engine": info.engine,
                "engine_evidence": info.engine_evidence,
                "size_bytes": info.total_size,
                "recommended_mode": analysis.recommended_mode,
                "encodings": analysis.detected_encodings,
                "xp3": [asdict(archive) | {"is_encrypted": archive.is_encrypted} for archive in info.xp3_files],
                "warnings": analysis.all_warnings,
                "compatibility_plan": analysis.large_game_plan.to_dict() if analysis.large_game_plan else None,
            }, ensure_ascii=True, indent=2))
            return 0

        devices = probe_connected_devices() if args.deploy or args.device else []
        device = next((item for item in devices if item.serial == args.device), None)
        if not args.device and len(devices) == 1:
            device = devices[0]
        if (args.deploy or args.device) and device is None:
            raise PorterError("E5002", reason="请指定一个已连接的 ADB 设备。")

        config = ConversionConfig(
            game_dir=args.game_dir, output_mode=args.mode, output_path=args.output,
            app_name=args.name, package_name=args.package, icon_path=args.icon,
            custom_font=args.font, template_apk=args.template, keystore_dir=args.keystore,
            abis=args.abi or ["arm64-v8a"],
            orientation=args.orientation or (device.recommended_orientation if device else "sensorLandscape"),
            control_preset=args.controls,
            script_encoding=args.script_encoding,
        )

        def log(message, level):
            print(f"[{level}] {message}", file=sys.stderr, flush=True)

        result = run_conversion(config, log_cb=log)
        receipt = {"conversion": asdict(result)}
        if args.deploy:
            deployed = deploy_apk_to_device(
                result.output_path, result.package_name, device_serial=device.serial, log_cb=log,
            )
            receipt["deployment"] = asdict(deployed)
        print(json.dumps(receipt, ensure_ascii=True, indent=2))
        return int(args.deploy and (deployed.crash_detected or not deployed.launched))
    except Exception as exc:
        diagnostic = classify_exception(exc)
        print(json.dumps({"error": asdict(diagnostic)}, ensure_ascii=True, indent=2), file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
