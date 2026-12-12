<#
.SYNOPSIS
  Build the MailCraft desktop app locally.

.DESCRIPTION
  Builds the mailcraft package in debug mode by default. Use -Release for an optimized build.
  When the Rust target uses MSVC, this script locates Visual Studio Build Tools and loads its
  linker environment before invoking Cargo.

.EXAMPLE
  .\build.ps1
  .\build.ps1 -Release
#>
[CmdletBinding()]
param(
  [switch] $Release
)

$ErrorActionPreference = 'Stop'
$Root = $PSScriptRoot

$CargoCommand = Get-Command cargo.exe -ErrorAction SilentlyContinue
$Cargo = if ($CargoCommand) { $CargoCommand.Source } else { Join-Path $HOME '.cargo\bin\cargo.exe' }
if (-not (Test-Path -LiteralPath $Cargo)) {
  throw 'cargo.exe was not found. Install Rust with rustup or add .cargo\bin to PATH.'
}

$RustcCommand = Get-Command rustc.exe -ErrorAction SilentlyContinue
$Rustc = if ($RustcCommand) { $RustcCommand.Source } else { Join-Path (Split-Path $Cargo) 'rustc.exe' }
if (-not (Test-Path -LiteralPath $Rustc)) {
  throw 'rustc.exe was not found beside Cargo or on PATH.'
}

$RustcInfo = & $Rustc -vV
if ($LASTEXITCODE -ne 0) { throw "rustc -vV failed with exit code $LASTEXITCODE" }
$HostLine = $RustcInfo | Where-Object { $_ -match '^host: ' } | Select-Object -First 1
if (-not $HostLine) { throw 'could not determine the Rust host target' }
$BuildTarget = if ($env:CARGO_BUILD_TARGET) { $env:CARGO_BUILD_TARGET } else { $HostLine -replace '^host: ', '' }

$CargoArgs = @('build', '--locked', '-p', 'mailcraft')
if ($Release) { $CargoArgs += '--release' }

$ExitCode = 0
if ($BuildTarget -match '-pc-windows-msvc$' -and -not $env:VSCMD_ARG_TGT_ARCH) {
  $VsWhere = $null
  if (${env:ProgramFiles(x86)}) {
    $VsWhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
  }

  $VcVars = $null
  if ($VsWhere -and (Test-Path -LiteralPath $VsWhere)) {
    $InstallPath = & $VsWhere -latest -products '*' `
      -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath |
      Select-Object -First 1
    if ($InstallPath) {
      $Candidate = Join-Path $InstallPath 'VC\Auxiliary\Build\vcvars64.bat'
      if (Test-Path -LiteralPath $Candidate) { $VcVars = $Candidate }
    }
  }

  if (-not $VcVars) {
    $VsRoots = @(
      (Join-Path $env:ProgramFiles 'Microsoft Visual Studio'),
      (Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio')
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }
    foreach ($VsRoot in $VsRoots) {
      foreach ($Version in Get-ChildItem -LiteralPath $VsRoot -Directory -ErrorAction SilentlyContinue) {
        foreach ($Edition in Get-ChildItem -LiteralPath $Version.FullName -Directory -ErrorAction SilentlyContinue) {
          $Candidate = Join-Path $Edition.FullName 'VC\Auxiliary\Build\vcvars64.bat'
          if (Test-Path -LiteralPath $Candidate) {
            $VcVars = $Candidate
            break
          }
        }
        if ($VcVars) { break }
      }
      if ($VcVars) { break }
    }
  }

  if (-not $VcVars) {
    throw 'The Rust target uses MSVC, but Visual Studio C++ Build Tools were not found.'
  }

  $CargoCommandLine = '"' + $Cargo + '" ' + ($CargoArgs -join ' ')
  $CommandLine = 'call "' + $VcVars + '" >nul && cd /d "' + $Root + '" && ' + $CargoCommandLine
  & $env:ComSpec /d /c $CommandLine
  $ExitCode = $LASTEXITCODE
}
else {
  Push-Location $Root
  try {
    & $Cargo @CargoArgs
    $ExitCode = $LASTEXITCODE
  }
  finally {
    Pop-Location
  }
}

if ($ExitCode -ne 0) { throw "cargo build failed with exit code $ExitCode" }

$Profile = if ($Release) { 'release' } else { 'debug' }
$TargetDir = if ($env:CARGO_TARGET_DIR) {
  if ([IO.Path]::IsPathRooted($env:CARGO_TARGET_DIR)) { $env:CARGO_TARGET_DIR }
  else { Join-Path $Root $env:CARGO_TARGET_DIR }
}
else {
  Join-Path $Root 'target'
}
Write-Output "Built: $(Join-Path $TargetDir "$Profile\mailcraft.exe")"
