# Tidyfold installer for Windows (64-bit). No admin needed.
#
#   irm https://tidyfold.pages.dev/install.ps1 | iex
#
# Downloads the latest release from GitHub, checks its SHA-256 against the release's SHA256SUMS,
# installs Tidyfold.exe to %LOCALAPPDATA%\Programs\Tidyfold and adds Start menu and Desktop
# shortcuts. Run it again to update. Only the Movies part, as an app of its own:
#
#   $env:TIDYFOLD_APP='tidyfold-movies'; irm https://tidyfold.pages.dev/install.ps1 | iex
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'   # the progress bar makes downloads very slow on PowerShell 5.1
    $repo = 'saikatnjm/tidyfold'
    $movies = $env:TIDYFOLD_APP -eq 'tidyfold-movies'
    $name = if ($movies) { 'Tidyfold Movies' } else { 'Tidyfold' }
    $file = if ($movies) { 'Tidyfold-Movies-windows-x64.exe' } else { 'Tidyfold-windows-x64.exe' }
    $url = if ($env:TIDYFOLD_URL) { $env:TIDYFOLD_URL } else { "https://github.com/$repo/releases/latest/download" }
    $dir = Join-Path $env:LOCALAPPDATA "Programs\$name"
    $exe = Join-Path $dir "$name.exe"
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid())
    if (-not [Environment]::Is64BitOperatingSystem) { throw "$name needs 64-bit Windows." }
    New-Item -ItemType Directory -Force -Path $tmp, $dir | Out-Null
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

    try {
        Write-Host "> Downloading $file" -ForegroundColor Green
        try { Invoke-WebRequest "$url/$file" -OutFile "$tmp\$file" -UseBasicParsing }
        catch { throw "Download failed. Check your internet connection. All releases: https://github.com/$repo/releases" }
        # Never install a file we couldn't check.
        try { Invoke-WebRequest "$url/SHA256SUMS" -OutFile "$tmp\SHA256SUMS" -UseBasicParsing }
        catch { throw "Couldn't download SHA256SUMS to check the file. Nothing was installed." }
        $line = Select-String -Path "$tmp\SHA256SUMS" -Pattern " \*?$([regex]::Escape($file))$" | Select-Object -First 1
        $want = if ($line) { $line.Line.Split(' ')[0].ToLower() } else { '' }
        $have = (Get-FileHash "$tmp\$file" -Algorithm SHA256).Hash.ToLower()
        if (-not $want -or $want -ne $have) { throw 'Checksum mismatch: the download is damaged or was changed. Nothing was installed.' }
        Write-Host '> Checksum OK' -ForegroundColor Green

        # An open app locks its .exe, but it can be renamed: move it aside, then copy. The new
        # name is unique, as a window from before the last update may still lock an older one.
        Get-ChildItem $dir -Filter '*.old' | Remove-Item -Force -ErrorAction SilentlyContinue
        if (Test-Path $exe) { Rename-Item $exe "$name.exe.$([guid]::NewGuid().ToString('N')).old" }
        Copy-Item "$tmp\$file" $exe -Force
        Unblock-File $exe -ErrorAction SilentlyContinue
    } finally {
        Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    }

    # Start menu and Desktop shortcuts, with the app's icon
    $ico = if ($movies) { 'tidyfold-movies.ico' } else { 'tidyfold.ico' }
    $icon = Join-Path $dir $ico
    try { Invoke-WebRequest "https://tidyfold.pages.dev/$ico" -OutFile $icon -UseBasicParsing } catch { }
    $shell = New-Object -ComObject WScript.Shell
    foreach ($place in 'Programs', 'Desktop') {
        $link = $shell.CreateShortcut((Join-Path ([Environment]::GetFolderPath($place)) "$name.lnk"))
        $link.TargetPath = $exe
        $link.WorkingDirectory = $dir
        if (Test-Path $icon) { $link.IconLocation = $icon }
        $link.Description = if ($movies) { 'Films from this computer and your servers' } else { 'Tidyfold file manager' }
        $link.Save()
    }

    Write-Host "> Installed $exe" -ForegroundColor Green
    Write-Host ''
    Write-Host "  Open ""$name"" from the Start menu or the Desktop shortcut."
    Write-Host "  To remove it: delete the folder $dir and the ""$name"" shortcuts. Your files and settings are not touched."
}
