$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    # Thresholds and correctness assertions live next to the workloads in Rust.
    & cargo run --release --locked --example bench_update_gate
    if ($LASTEXITCODE -ne 0) { throw "Benchmark failed (exit $LASTEXITCODE)" }
}
finally { Pop-Location }
