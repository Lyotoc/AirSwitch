$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    # Build outside the live application directory, which Windows may have locked.
    $out = Join-Path (Get-Location).Path 'target/verified'
    & cargo build --locked --release --target-dir $out
    if ($LASTEXITCODE -ne 0) { throw "Release build failed (exit $LASTEXITCODE)" }
    $platform = & rustc --print cfg
    if ($LASTEXITCODE -ne 0) { throw 'Cannot read host target' }
    $arch = ($platform -match '^target_arch=')[0].Split('"')[1]
    $release = Join-Path $out 'release'
    $files = @((Join-Path $release 'airswitch.exe'), (Resolve-Path 'LICENSE').Path)
    if ($platform -notcontains 'target_env="msvc"') {
        $files += Join-Path $release 'WebView2Loader.dll'
    }
    $zip = Join-Path $out "AirSwitch-Windows-$arch.zip"
    Compress-Archive -LiteralPath $files -DestinationPath $zip -Force
    $check = Join-Path $out ('package-check-' + [guid]::NewGuid().ToString('N'))
    try {
        Expand-Archive -LiteralPath $zip -DestinationPath $check
        foreach ($file in $files) {
            $copy = Join-Path $check (Split-Path -Leaf $file)
            if ((Get-FileHash -LiteralPath $file).Hash -ne (Get-FileHash -LiteralPath $copy).Hash) {
                throw "Archive mismatch for $file"
            }
        }
        $proc = Start-Process -FilePath (Join-Path $check 'airswitch.exe') -ArgumentList '--check-runtime' -WorkingDirectory $check -WindowStyle Hidden -PassThru -Wait
        if ($proc.ExitCode -ne 0) { throw "WebView2 runtime check failed (exit $($proc.ExitCode))" }
        Write-Output "PASS: extracted and loaded $zip"
    }
    finally {
        if (Test-Path -LiteralPath $check) {
            $actual = (Resolve-Path -LiteralPath $check).Path
            if ((Split-Path -Parent $actual) -eq (Resolve-Path -LiteralPath $out).Path -and (Split-Path -Leaf $actual) -match '^package-check-[0-9a-f]{32}$') {
                Remove-Item -LiteralPath $actual -Recurse -Force
            }
        }
    }
}
finally { Pop-Location }
