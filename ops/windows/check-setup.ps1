# Exercise the packaged installer in memory and under a fresh scratch folder.
# Never Show(), press Install, create shortcuts or apply firewall rules.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$SetupFile,
    [Parameter(Mandatory=$true)][string]$ScratchDir
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if ([Threading.Thread]::CurrentThread.ApartmentState -ne 'STA') { throw 'Run using powershell.exe -STA' }
$exe = (Get-Item -LiteralPath $SetupFile).FullName
if (Test-Path -LiteralPath $ScratchDir) { throw 'Choose a new scratch directory.' }
$dir = (New-Item -ItemType Directory -Path $ScratchDir).FullName
$stage = (New-Item -ItemType Directory -Path (Join-Path $dir 'stage')).FullName
Add-Type -AssemblyName System.Drawing,System.Windows.Forms
[System.Windows.Forms.Application]::EnableVisualStyles()
$assembly = [Reflection.Assembly]::LoadFile($exe)
$package = $assembly.GetType('Package',$true)
$private = [Reflection.BindingFlags]'NonPublic,Static'
$null = $package.GetMethod('Verify',$private).Invoke($null,@())
$null = $package.GetMethod('Extract',$private).Invoke($null,@($stage))
$match = $package.GetMethod('Current',$private)
if (!$match.Invoke($null,@($stage))) { throw 'Staged payload did not pass repair checks.' }
$files = @(Get-ChildItem -LiteralPath $stage -File)
if ($files.Count -ne 4) { throw 'Expected four files' }
# A missing helper must be detected, not silently treated as a complete install.
$extra = Join-Path $dir 'helper-held.exe'
$helper = Join-Path $stage 'aaas-media.exe'
[IO.File]::Move($helper, $extra)
try {
    if ($match.Invoke($null,@($stage))) { throw 'Repair test accepted an incomplete payload' }
} finally { [IO.File]::Move($extra, $helper) }
'Installer: verified, extracted four binaries, detected an absent helper.'
$type = $assembly.GetType('Setup',$true)
$flags = [Reflection.BindingFlags]'NonPublic,Instance'
foreach ($state in 'install','repair','connection') {
    $repair = $state -eq 'repair'
    $form = [Activator]::CreateInstance($type,$flags,$null,[object[]]@($repair,$repair),$null)
    $hostPanel = [System.Windows.Forms.Panel]::new()
    try {
        # Top-level hidden forms don't create visible children, so their
        # DrawToBitmap can return an all-white client. Embed the content
        # as a child of a detached, never-shown panel. No desktop window.
        $size = $form.ClientSize
        $form.TopLevel = $false
        $form.FormBorderStyle = 'None'
        $form.ClientSize = $size
        $hostPanel.Size = $size
        $hostPanel.Controls.Add($form)
        $form.Visible = $true
        $hostPanel.CreateControl()
        $form.CreateControl()
        if ($state -eq 'connection') { $null = $type.GetMethod('ConnectionOptions',$flags).Invoke($form,@()) }
        $form.PerformLayout()
        $bitmap = [Drawing.Bitmap]::new($form.Width,$form.Height)
        try {
            $form.DrawToBitmap($bitmap,[Drawing.Rectangle]::new(0,0,$form.Width,$form.Height))
            $bitmap.Save((Join-Path $dir ($state + '.png')),[Drawing.Imaging.ImageFormat]::Png)
            $ink=0
            for ($y=0; $y -lt $bitmap.Height; $y+=3) {
                for ($x=0; $x -lt $bitmap.Width; $x+=3) {
                    $p=$bitmap.GetPixel($x,$y)
                    if ($p.A -gt 200 -and $p.GetBrightness() -lt 0.65) { $ink++ }
                }
            }
            if ($ink -lt 100) { throw "Blank $state capture" }
        } finally { $bitmap.Dispose() }
        if ($form.TopLevel -or $hostPanel.FindForm()) { throw 'Expected offscreen form.' }
    } finally { $form.Dispose(); $hostPanel.Dispose() }
}
'Rendered setup, repair and connection screens without opening any window.'
