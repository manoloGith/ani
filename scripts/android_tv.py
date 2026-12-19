#!/usr/bin/env python3
"""Adapta el proyecto Android generado por `tauri android init` a Android TV.

- Lanzador de TV (LEANBACK_LAUNCHER) y banner.
- Pantalla táctil no obligatoria (si no, la Play Store / el sistema la oculta en TV).
- Tráfico HTTP permitido (el reproductor usa el proxy local http://127.0.0.1).
- Orientación horizontal.
"""
import re
import shutil
import sys
from pathlib import Path

root = Path(__file__).resolve().parent.parent
gen = root / "src-tauri" / "gen" / "android" / "app" / "src" / "main"
manifest = gen / "AndroidManifest.xml"
if not manifest.exists():
    sys.exit(f"No existe {manifest}: ejecuta antes `npx tauri android init`")

xml = manifest.read_text(encoding="utf-8")

features = (
    '    <uses-feature android:name="android.software.leanback" android:required="false" />\n'
    '    <uses-feature android:name="android.hardware.touchscreen" android:required="false" />\n'
)
if "android.software.leanback" not in xml:
    xml = re.sub(r"(<application\b)", features + r"\1", xml, count=1)

def patch_app(m):
    tag = m.group(0)
    if "android:banner" not in tag:
        tag = tag.replace("<application", '<application android:banner="@drawable/tv_banner"', 1)
    if "usesCleartextTraffic" in tag:
        tag = re.sub(r'android:usesCleartextTraffic="[^"]*"', 'android:usesCleartextTraffic="true"', tag)
    else:
        tag = tag.replace("<application", '<application android:usesCleartextTraffic="true"', 1)
    return tag

xml = re.sub(r"<application\b[^>]*>", patch_app, xml, count=1)

if "LEANBACK_LAUNCHER" not in xml:
    xml = re.sub(
        r'(<category android:name="android.intent.category.LAUNCHER"\s*/>)',
        r'\1\n                <category android:name="android.intent.category.LEANBACK_LAUNCHER" />',
        xml,
        count=1,
    )

def patch_activity(m):
    tag = m.group(0)
    if "screenOrientation" not in tag:
        tag = tag.replace("<activity", '<activity android:screenOrientation="sensorLandscape"', 1)
    return tag

xml = re.sub(r"<activity\b[^>]*>", patch_activity, xml, count=1)
manifest.write_text(xml, encoding="utf-8")

drawable = gen / "res" / "drawable"
drawable.mkdir(parents=True, exist_ok=True)
shutil.copy(root / "assets" / "tv_banner.png", drawable / "tv_banner.png")

for needle in ("LEANBACK_LAUNCHER", "android.software.leanback", "tv_banner", 'usesCleartextTraffic="true"'):
    if needle not in xml:
        sys.exit(f"No se pudo aplicar «{needle}» al manifiesto:\n{xml}")
print("Manifiesto adaptado a Android TV:")
print(xml)
