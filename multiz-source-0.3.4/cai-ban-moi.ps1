# Cài bản Minhland Chat mới (02/12): sửa xưng hô anh/chị, không nhắn lại khách đã kết bạn, tách chiến dịch theo lô.
# Chạy: chuột phải -> Run with PowerShell. Tài khoản Zalo không bị đăng xuất; chiến dịch tự chạy tiếp sau khi mở lại.
$dir = "C:\Users\quang\AppData\Local\Programs\Minhland Chat"
$new = "G:\ollama-models\multiz-source-0.3.4\multiz\target\release\minhland-chat.exe"
Copy-Item "$dir\MinhlandChat.exe" "$dir\MinhlandChat.exe.bak-before-campaign-batches" -Force
# dong em truoc de Chrome kip luu phien dang nhap (buoc tat lam WhatsApp phai quet lai ma QR); con sot moi buoc tat
Start-Process $new -ArgumentList "--quit" -Wait
Stop-Process -Name MinhlandChat -Force -Confirm:$false -ErrorAction SilentlyContinue
$t = 0
while ((Get-Process -Name MinhlandChat -ErrorAction SilentlyContinue) -and $t -lt 20) { Start-Sleep -Milliseconds 500; $t++ }
if (Get-Process -Name MinhlandChat -ErrorAction SilentlyContinue) { Write-Host "App van con chay - dung lai, chua cai."; Read-Host "Enter de dong"; exit 1 }
Copy-Item $new "$dir\MinhlandChat.exe" -Force
Start-Process "$dir\MinhlandChat.exe"
Write-Host "Da cai ban moi va mo lai Minhland Chat."
Start-Sleep -Seconds 3
