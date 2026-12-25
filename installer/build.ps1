# 編譯程式並產生要發布的檔案；有 intranet.json 時另外做一份內網版：
#   target\installer\<版本來源>\DeskCalendar-Setup-<版本>.exe     安裝檔
#   target\installer\<版本來源>\DeskCalendar-Portable-<版本>.zip  可攜版
#   target\installer\<版本來源>\latest.json                     給程式檢查更新用
# 兩份的程式相同，內網版多附一個 update-source.txt，先問內網有沒有新版。
# 需要 Rust 與 Inno Setup 6（winget install JRSoftware.InnoSetup）。
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$work = Join-Path $root 'target\installer'
$channels = @(
    @{ Name = 'github'; Page = 'https://github.com/qwe111845/desk-calendar/releases/latest' }
)
# 內網版的網址另外放，沒有這個檔就只做 GitHub 版：{ "name": …, "page": 下載頁, "source": latest.json 的網址 }
$intranet = Join-Path $PSScriptRoot 'intranet.json'
if (Test-Path $intranet) {
    $i = Get-Content $intranet -Raw -Encoding UTF8 | ConvertFrom-Json
    $channels += @{ Name = $i.name; Page = $i.page; Source = $i.source }
}
$marker = @'
有這個檔案時，行事曆以可攜版執行：行程與設定都存在旁邊的 data 資料夾，不寫入這台電腦。

換新版：先在右下角的圖示上按右鍵選「結束」，再把新版的檔案解壓縮蓋過去。data 資料夾不要刪。
'@
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'

$iscc = "$env:LOCALAPPDATA\Programs\Inno Setup 6", "${env:ProgramFiles(x86)}\Inno Setup 6", "$env:ProgramFiles\Inno Setup 6" |
    ForEach-Object { Join-Path $_ 'ISCC.exe' } | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw '找不到 Inno Setup 6，請先執行：winget install JRSoftware.InnoSetup' }

Push-Location $root
try {
    New-Item -ItemType Directory -Force $work | Out-Null
    $utf8 = New-Object Text.UTF8Encoding $false
    # 錯誤訊息會帶原始碼路徑；換掉開頭，發布的程式才不會有這台電腦的使用者名稱。
    [IO.File]::WriteAllText("$work\release.toml", @"
[target.x86_64-pc-windows-msvc]
rustflags = ['--remap-path-prefix=$env:USERPROFILE\.cargo=cargo', '--remap-path-prefix=$root=src']
"@, $utf8)
    & $cargo build --release --quiet --config "$work\release.toml"
    if ($LASTEXITCODE) { throw '編譯失敗' }
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes("$root\target\release\desk-calendar.exe"))
    if ($text.IndexOf($env:USERPROFILE, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw '程式裡還有這台電腦的使用者路徑' }

    # 安裝檔與精靈右上角用同一個圖示。
    $ico = Get-ChildItem 'target\release\build' -Recurse -Filter app.ico | Sort-Object LastWriteTime | Select-Object -Last 1
    Copy-Item $ico.FullName "$work\app.ico" -Force
    Add-Type -AssemblyName System.Drawing
    $icon = New-Object Drawing.Icon "$work\app.ico", 256, 256
    foreach ($size in 58, 116) {
        $png = New-Object Drawing.Bitmap $size, $size
        $g = [Drawing.Graphics]::FromImage($png)
        $g.InterpolationMode = 'HighQualityBicubic'
        $g.DrawImage($icon.ToBitmap(), 0, 0, $size, $size)
        $png.Save("$work\icon-$size.png")
        $g.Dispose(); $png.Dispose()
    }
    $icon.Dispose()

    $exe = Get-Item 'target\release\desk-calendar.exe'
    $version = $exe.VersionInfo.ProductVersion.Trim()
    foreach ($c in $channels) {
        # 每次重做，免得混進舊版的檔案。
        $out = Join-Path $work $c.Name
        if (Test-Path $out) { Remove-Item $out -Recurse -Force }
        $app = Join-Path $out 'DeskCalendar'
        New-Item -ItemType Directory $app | Out-Null
        Copy-Item $exe.FullName $app
        [IO.File]::WriteAllText("$app\portable.txt", $marker, [Text.Encoding]::UTF8)
        $options = @('/Qp', "/O$out")
        if ($c.Source) {
            [IO.File]::WriteAllText("$app\update-source.txt", $c.Source, $utf8)
            $options += "/DUpdateSource=$app\update-source.txt"
        }
        & $iscc $options 'installer\desk-calendar.iss'
        if ($LASTEXITCODE) { throw '安裝檔產生失敗' }
        Compress-Archive $app "$out\DeskCalendar-Portable-$version.zip"
        Remove-Item $app -Recurse -Force
        [IO.File]::WriteAllText("$out\latest.json", (@{ version = $version; page = $c.Page } | ConvertTo-Json), $utf8)
    }
}
finally { Pop-Location }

Get-ChildItem $channels.ForEach({ Join-Path $work $_.Name }) -File | ForEach-Object {
    '{0}  {1:N1} MB  SHA256 {2}' -f $_.FullName, ($_.Length / 1MB), (Get-FileHash $_.FullName).Hash
}
