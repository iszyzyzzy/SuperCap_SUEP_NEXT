if (Test-Path "build") {
    Write-Host "正在清理 build 目录..." -ForegroundColor Cyan
    # 删除 build 文件夹下的所有子项，但保留 build 文件夹本身
    Remove-Item -Path "build\*" -Recurse -Force
    Write-Host "清理完成！" -ForegroundColor Green
} else {
    Write-Warning "未找到 build 目录。"
}