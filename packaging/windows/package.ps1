# Makes dist\ruflow-<version>-windows-x64.zip and dist\ruflow-<version>-windows-x64-setup.exe
# from target\release\ruflow.exe. Needs Inno Setup 6 and target\THIRD-PARTY-LICENSES.txt.
param([Parameter(Mandatory)] [string] $Version)
$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\..\.."

New-Item -ItemType Directory -Force dist\ruflow | Out-Null
Copy-Item target\release\ruflow.exe, target\THIRD-PARTY-LICENSES.txt, README.md dist\ruflow
Copy-Item LICENSE dist\ruflow\LICENSE.txt
Copy-Item NOTICE dist\ruflow\NOTICE.txt

Compress-Archive -Force dist\ruflow "dist\ruflow-$Version-windows-x64.zip"
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" /Qp "/DVersion=$Version" packaging\windows\ruflow.iss
if ($LASTEXITCODE) { throw "Inno Setup failed with exit code $LASTEXITCODE" }
Remove-Item -Recurse dist\ruflow
Get-ChildItem dist
