@echo off
cd /d "%~dp0"

python --version >nul 2>nul
if errorlevel 1 (
  echo [错误] 未找到可用的 python，请安装 Python 3.10+ 并加入 PATH
  pause
  exit /b 1
)

echo [build] 安装依赖 ...
python -m pip install --disable-pip-version-check -q -r requirements.txt
if errorlevel 1 (
  echo [错误] 依赖安装失败，请检查网络后重试
  pause
  exit /b 1
)
python -m pip install --disable-pip-version-check -q pyinstaller
python -m PyInstaller --version >nul 2>nul
if errorlevel 1 (
  echo [错误] pyinstaller 安装失败，请检查网络后重试
  pause
  exit /b 1
)

echo [build] 开始打包（单文件 dist\GalleryApp.exe）...
python -m PyInstaller --clean --noconfirm --onefile --name GalleryApp --add-data "templates;templates" --add-data "static;static" app.py

if errorlevel 1 (
  echo [build] 打包失败，请检查上方报错
  pause
  exit /b 1
)

echo.
echo [build] 完成：dist\GalleryApp.exe
echo 数据（config.json / paths.txt / gallery.db / cache）会在 exe 同目录生成。
pause
