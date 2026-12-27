# Installs ru-flow with the installer in dist\, starts the server and the desktop app,
# and uninstalls it again. Changes the machine: meant for a throwaway one.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\..\.."

function Assert($ok, $what) { if ($ok) { "ok: $what" } else { throw "failed: $what" } }
function UserPath { [Environment]::GetEnvironmentVariable('Path', 'User') }

$setup = Get-Item dist\*-setup.exe
$pathBefore = UserPath
$installer = Start-Process $setup '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru
Assert ($installer.ExitCode -eq 0) 'the installer finished'

$app = "$env:LOCALAPPDATA\Programs\ru-flow"
$exe = "$app\ruflow.exe"
Assert (Test-Path "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\ru-flow.lnk") 'it is in the Start menu'
Assert ((UserPath) -split ';' -contains $app) 'it is on PATH'
foreach ($file in 'LICENSE.txt', 'NOTICE.txt', 'THIRD-PARTY-LICENSES.txt') {
    Assert (Test-Path "$app\$file") "it comes with $file"
}
& $exe --version

# The Start menu, the desktop and Explorer show the icon that is inside the .exe.
Add-Type -AssemblyName System.Drawing
$icon = [System.Drawing.Icon]::ExtractAssociatedIcon($exe).ToBitmap()
$logo = [System.Drawing.Icon]::new("$PWD\assets\logo\ru-flow.ico", 32, 32).ToBitmap()
$wrong = 8..24 | Where-Object { $icon.GetPixel($_, $_) -ne $logo.GetPixel($_, $_) }
Assert (-not $wrong) 'its icon is the logo'

$work = New-Item -ItemType Directory "$env:RUNNER_TEMP\my runs" -Force # a space, as in many Windows paths
$server = Start-Process $exe 'server --port 5111 --no-serve-artifacts' -WorkingDirectory $work -PassThru -NoNewWindow
$api = 'http://127.0.0.1:5111/api/2.0/mlflow'
Invoke-RestMethod http://127.0.0.1:5111/health -MaximumRetryCount 20 -RetryIntervalSec 1
Invoke-RestMethod "$api/experiments/create" -Method Post -Body '{"name": "try"}' | Out-Null
$run = (Invoke-RestMethod "$api/runs/create" -Method Post -Body '{"experiment_id": "1", "run_name": "first"}').run.info
Assert ($run.artifact_uri -like 'file:///?:/*/my runs/mlruns/1/*/artifacts') "MLflow can read $($run.artifact_uri)"
Stop-Process $server
Wait-Process -InputObject $server

Push-Location $work
'hello' | Set-Content note.txt
& $exe artifacts log-artifact --local-file note.txt --run-id $run.run_id
Assert (Test-Path "mlruns\1\$($run.run_id)\artifacts\note.txt") 'an artifact lands in the right folder'
Pop-Location

# Build machines have no graphics driver, so give the app Mesa's software OpenGL.
$mesa = '26.3.3'
Invoke-WebRequest "https://github.com/pal1000/mesa-dist-win/releases/download/$mesa/mesa3d-$mesa-release-msvc.7z" -OutFile "$env:RUNNER_TEMP\mesa.7z"
$hash = (Get-FileHash "$env:RUNNER_TEMP\mesa.7z" -Algorithm SHA256).Hash
Assert ($hash -eq '13e1eac06eae95235d9fc539479e76249aae620073db2a9f3724c25a4d92f48c') 'Mesa is the expected file'
7z e "$env:RUNNER_TEMP\mesa.7z" "-o$app" x64\opengl32.dll x64\libgallium_wgl.dll -y | Out-Null

$env:GALLIUM_DRIVER = 'llvmpipe' # the CPU renderer; Mesa would try Direct3D 12 first

# RUFLOW_TOUR makes the app visit every page, save a screenshot of each, and quit.
$env:RUFLOW_TOUR = "$PWD\screenshots"
$log = "$env:RUNNER_TEMP\ui.log"
$ui = Start-Process $exe ui -WorkingDirectory $work -PassThru -RedirectStandardError $log
$null = $ui.Handle # without this, PowerShell forgets the exit code

# The taskbar shows the window's big icon. (MainWindowHandle would do, but winit also has
# an invisible helper window that Windows calls visible. This is the class of the real one.)
$user32 = Add-Type -Name User32 -Namespace Try -PassThru -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string windowClass, string title);
[DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr window, uint message, IntPtr w, IntPtr l);
'@
$window = $smallIcon = $bigIcon = [IntPtr]::Zero
while ($bigIcon -eq 0 -and -not $ui.HasExited) {
    Start-Sleep -Milliseconds 100
    $found = $user32::FindWindow('Window Class', [NullString]::Value)
    if ($found -eq 0) { continue }
    $window = $found
    $smallIcon = $user32::SendMessage($window, 0x7F, 0, 0) # WM_GETICON
    $bigIcon = $user32::SendMessage($window, 0x7F, 1, 0)
}
"window $window, small icon $smallIcon, big icon $bigIcon"
Assert ($bigIcon -ne 0) 'the window has an icon for the taskbar'
$middle = [System.Drawing.Icon]::FromHandle($bigIcon).ToBitmap()
$middle = $middle.GetPixel($middle.Width / 2, $middle.Height * 0.6)
Assert ($middle.R - $middle.B -gt 80) "it is the orange crab ($middle)"

$finished = $ui.WaitForExit(180000)
Get-Content $log
if (-not $finished) { Stop-Process $ui; throw 'failed: the app did not finish its tour' }
Assert ($ui.ExitCode -eq 0) "the desktop app ran (exit code $($ui.ExitCode))"
Assert ((Get-ChildItem screenshots\*.png).Count -ge 5) 'it drew its pages'

Remove-Item "$app\opengl32.dll", "$app\libgallium_wgl.dll"
Start-Process "$app\unins000.exe" '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait
Assert (-not (Test-Path $exe)) 'it uninstalls'
Assert ("$(UserPath)".TrimEnd(';') -eq "$pathBefore".TrimEnd(';')) 'PATH is back to what it was'
