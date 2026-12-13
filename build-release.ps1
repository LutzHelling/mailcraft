<#
.SYNOPSIS
  Build the MailCraft desktop app in release mode.

.DESCRIPTION
  Delegates to build.ps1 with -Release, preserving its MSVC detection and target handling.

.EXAMPLE
  .\build-release.ps1
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$BuildScript = Join-Path $PSScriptRoot 'build.ps1'
& $BuildScript -Release
