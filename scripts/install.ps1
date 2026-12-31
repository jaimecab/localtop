& {
    $ErrorActionPreference = 'Stop'
    if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64' -and $env:PROCESSOR_ARCHITEW6432 -ne 'AMD64') {
        throw 'Requires Windows x64.'
    }
    $tag = (Invoke-RestMethod 'https://api.github.com/repos/jaimecab/localtop/releases/latest').tag_name
    if ($tag -cnotmatch '^v\d+\.\d+\.\d+$') { throw 'Unexpected release tag.' }
    $url = "https://github.com/jaimecab/localtop/releases/download/$tag"
    $file = "localtop-$tag-x86_64-pc-windows-msvc.zip"
    $tmp = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString()))
    try {
        $zip = Join-Path $tmp.FullName $file
        $list = Join-Path $tmp.FullName 'SHA256SUMS.txt'
        Invoke-WebRequest -UseBasicParsing "$url/SHA256SUMS.txt" -OutFile $list
        Invoke-WebRequest -UseBasicParsing "$url/$file" -OutFile $zip
        $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
        if (!(Select-String -LiteralPath $list -Quiet -Pattern "^$hash\s+$([regex]::Escape($file))$")) {
            throw 'SHA-256 mismatch.'
        }
        Expand-Archive -LiteralPath $zip -DestinationPath $tmp.FullName
        $dest = if ($env:LOCALTOP_BIN_DIR) { $env:LOCALTOP_BIN_DIR } else { Join-Path $HOME '.local\bin' }
        New-Item -ItemType Directory -Force -Path $dest | Out-Null
        Copy-Item -LiteralPath (Join-Path $tmp.FullName 'localtop.exe') -Destination $dest -Force
        Write-Output "Installed $tag in $dest. Add that directory to PATH if needed."
    } finally {
        Remove-Item -LiteralPath $tmp.FullName -Recurse -Force
    }
}
