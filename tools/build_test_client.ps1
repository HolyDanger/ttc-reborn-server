param([switch]$ExportSeed, [switch]$PlacementDebug)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$taskRoot = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $taskRoot
$taskJavaBin = 'C:/Program Files/Java/jdk-21/bin'
$taskBuildTools = (Join-Path $env:LOCALAPPDATA 'Android/Sdk') + '/build-tools/35.0.0'

$taskPatchArgs=@('tools/prepare_test_client.py','--builtin-defaults')
if($ExportSeed) {
    & ((Join-Path $env:LOCALAPPDATA 'Android/Sdk') + '/ndk/28.2.13676358/toolchains/llvm/prebuilt/windows-x86_64/bin/aarch64-linux-android21-clang.cmd') -shared -fPIC -O1 tools/native_seed_export.c -o '.tools/apk-decoded/lib/arm64-v8a/libttc-seed-export.so' -ldl -llog
    $taskPatchArgs+='--export-seed'
}
if($PlacementDebug) {
    & ((Join-Path $env:LOCALAPPDATA 'Android/Sdk') + '/ndk/28.2.13676358/toolchains/llvm/prebuilt/windows-x86_64/bin/aarch64-linux-android21-clang.cmd') -shared -fPIC -O1 tools/native_placement_debug.c -o '.tools/apk-decoded/lib/arm64-v8a/libttc-placement-debug.so' -ldl -llog
    $taskPatchArgs+='--placement-debug'
}
py -3.13 @taskPatchArgs
& "$taskJavaBin/java.exe" -jar '.tools/apktool.jar' b '.tools/apk-decoded' -o 'build/talking-tom-camp-revival-unsigned.apk'
if (!(Test-Path -LiteralPath '.tools/ttc-debug.jks')) {
    & "$taskJavaBin/keytool.exe" -genkeypair -keystore '.tools/ttc-debug.jks' -storepass android -keypass android -alias ttc-debug -keyalg RSA -keysize 2048 -validity 3650 -dname 'CN=TTC Local Development'
}
& "$taskBuildTools/zipalign.exe" -f -p 4 'build/talking-tom-camp-revival-unsigned.apk' 'build/talking-tom-camp-revival-aligned.apk'
& "$taskJavaBin/java.exe" -jar "$taskBuildTools/lib/apksigner.jar" sign --ks '.tools/ttc-debug.jks' --ks-key-alias ttc-debug --ks-pass pass:android --key-pass pass:android --out 'build/talking-tom-camp-revival-test.apk' 'build/talking-tom-camp-revival-aligned.apk'
& "$taskJavaBin/java.exe" -jar "$taskBuildTools/lib/apksigner.jar" verify 'build/talking-tom-camp-revival-test.apk'
Write-Output 'Verified local test APK: build/talking-tom-camp-revival-test.apk'
