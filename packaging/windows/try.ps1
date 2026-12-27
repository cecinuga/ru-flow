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

# TEMPORARY: find out why the check can't see the window of the app.
Add-Type -Name Probe -Namespace Try -MemberDefinition @'
delegate bool Each(IntPtr window, IntPtr l);
[DllImport("user32.dll")] static extern bool EnumWindows(Each each, IntPtr l);
[DllImport("user32.dll")] static extern bool EnumThreadWindows(uint thread, Each each, IntPtr l);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr window, System.Text.StringBuilder name, int size);
[DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
[DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr window, uint message, IntPtr w, IntPtr l);
[DllImport("user32.dll")] static extern IntPtr GetProcessWindowStation();
[DllImport("user32.dll")] static extern IntPtr GetThreadDesktop(uint thread);
[DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
[DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool GetUserObjectInformation(IntPtr o, int index, System.Text.StringBuilder name, int size, out int needed);
static string NameOf(IntPtr o) { var s = new System.Text.StringBuilder(200); int n; GetUserObjectInformation(o, 2, s, 400, out n); return s.ToString(); }
public static string Report(System.Diagnostics.Process p) {
    var r = new System.Text.StringBuilder();
    int all = 0;
    EnumWindows((w, l) => { all++; return true; }, IntPtr.Zero);
    r.Append("station " + NameOf(GetProcessWindowStation()) + " desktop " + NameOf(GetThreadDesktop(GetCurrentThreadId())) + " session " + System.Diagnostics.Process.GetCurrentProcess().SessionId + "/" + p.SessionId + ", " + all + " windows, foreground " + GetForegroundWindow());
    foreach (System.Diagnostics.ProcessThread t in p.Threads)
        EnumThreadWindows((uint)t.Id, (w, l) => {
            var c = new System.Text.StringBuilder(200); GetClassName(w, c, 200);
            r.Append("\n  thread " + t.Id + " on " + NameOf(GetThreadDesktop((uint)t.Id)) + " window " + w + " '" + c + "' visible " + IsWindowVisible(w) + " small " + SendMessage(w, 0x7F, (IntPtr)0, IntPtr.Zero) + " big " + SendMessage(w, 0x7F, (IntPtr)1, IntPtr.Zero));
            return true;
        }, IntPtr.Zero);
    return r.ToString();
}
'@
function Watch($name, $process) {
    for ($i = 0; $i -lt 12 -and -not $process.HasExited; $i++) {
        Start-Sleep -Milliseconds 400
        $process.Refresh()
        try { "$name ${i}: " + [Try.Probe]::Report($process) } catch { "$name ${i}: $_" }
    }
}
Watch 'new' $ui
$old = "$env:RUNNER_TEMP\v0.1"
Invoke-WebRequest https://github.com/cecinuga/ru-flow/releases/download/v0.1/ruflow-0.1.0-windows-x64.zip -OutFile "$old.zip"
Expand-Archive "$old.zip" $old
Copy-Item "$app\opengl32.dll", "$app\libgallium_wgl.dll" "$old\ruflow"
$env:RUFLOW_TOUR = "$env:RUNNER_TEMP\tour-v0.1"
Watch 'v0.1' (Start-Process "$old\ruflow\ruflow.exe" ui -WorkingDirectory $work -PassThru -RedirectStandardError "$log.old")

$finished = $ui.WaitForExit(180000)
Get-Content $log
if (-not $finished) { Stop-Process $ui; throw 'failed: the app did not finish its tour' }
Assert ($ui.ExitCode -eq 0) "the desktop app ran (exit code $($ui.ExitCode))"
Assert ((Get-ChildItem screenshots\*.png).Count -ge 5) 'it drew its pages'

Remove-Item "$app\opengl32.dll", "$app\libgallium_wgl.dll"
Start-Process "$app\unins000.exe" '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait
Assert (-not (Test-Path $exe)) 'it uninstalls'
Assert ("$(UserPath)".TrimEnd(';') -eq "$pathBefore".TrimEnd(';')) 'PATH is back to what it was'
