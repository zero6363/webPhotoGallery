@echo off
cd /d "%~dp0"

python --version >nul 2>nul
if errorlevel 1 (
  echo [错误] 未找到可用的 python，请安装 Python 3.10+ 并加入 PATH
  echo 如果安装后仍提示，请到 "设置-应用-应用执行别名" 关闭 python.exe 别名后重试。
  pause
  exit /b 1
)

echo [init] 检查依赖（首次较慢）...
python -m pip install --disable-pip-version-check -q -r requirements.txt
if errorlevel 1 echo [警告] 依赖安装失败（无网络？），尝试直接启动...

echo [run] 启动相册服务，浏览器将自动打开 http://127.0.0.1:8765
python app.py

echo.
echo [run] 服务已退出。
pause
