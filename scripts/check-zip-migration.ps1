# Exercise the updater's file operations only. The two archives stay read-only.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$CandidateZip,
    [string]$Baseline170
)
$ErrorActionPreference = 'Stop'
$candidate = (Get-Item -LiteralPath $CandidateZip).FullName
$digest = (Get-FileHash -LiteralPath $candidate -Algorithm SHA256).Hash.ToLowerInvariant()
$checksum = (Get-Content -LiteralPath "$candidate.sha256" -Raw -Encoding UTF8).TrimEnd()
if ($checksum -cne "$digest  $([IO.Path]::GetFileName($candidate))") {
    throw 'Candidate ZIP does not match its checksum or filename'
}

$test = 'packaged_zip_upgrade_and_rollback'
if ($PSBoundParameters.ContainsKey('Baseline170')) {
    $baseline = (Get-Item -LiteralPath $Baseline170).FullName
    $official = '754095e894857ef78e17b707b37068a3fdcba64308738181b06ec4ac39fc0e8e'
    if ((Get-FileHash -LiteralPath $baseline -Algorithm SHA256).Hash -ne $official) {
        throw 'Expected the official Windows x64 portable ZIP from v1.7.0'
    }
    if ($digest -eq $official) { throw 'The candidate must differ from v1.7.0' }
    $test = 'portable_zip_upgrade_and_rollback'
}

$oldCandidate = $env:ZAPRET_TEST_CANDIDATE_ZIP
$oldBase = $env:ZAPRET_TEST_BASE_ZIP
try {
    $env:ZAPRET_TEST_CANDIDATE_ZIP = $candidate
    if ($PSBoundParameters.ContainsKey('Baseline170')) { $env:ZAPRET_TEST_BASE_ZIP = $baseline }
    $manifest = Join-Path $PSScriptRoot '../src-tauri/Cargo.toml'
    $name = "platform::windows::updater::tests::$test"
    $output = & cargo test --locked --offline --manifest-path $manifest `
        --bin zapret2-supervisor --bin zapret2-svc $name -- --ignored --exact
    $code = $LASTEXITCODE
    $output | Write-Output
    if ($code -ne 0) { throw "Cargo failed ($code): $name" }
    if (@($output -match '^test result: ok\. 1 passed;').Count -ne 2) {
        throw "Expected $name to pass in both the GUI and service tests"
    }
    Write-Output "PASS $test in both binaries; candidate SHA-256: $digest"
} finally {
    $env:ZAPRET_TEST_CANDIDATE_ZIP = $oldCandidate
    $env:ZAPRET_TEST_BASE_ZIP = $oldBase
}
