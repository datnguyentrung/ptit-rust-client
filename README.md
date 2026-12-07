# Rust async API client

Yêu cầu: Rust stable và Cargo. Chạy lệnh tại thư mục chứa Cargo.toml.

## 1. Kiểm thử async (mặc định, không truy cập PTIT)

```powershell
cargo run --release -- --mock
```

Mock server tự mở cổng loopback 127.0.0.1 và nhận đúng JSON từ ảnh. Không cần token, không gửi request ra ngoài. Chỉnh `.env`:

- INTERVAL_MS=1000: 1 request/giây (tối thiểu 100 ms).
- DURATION_SECONDS=60: thời gian phát request, tối đa 60 giây.
- MAX_IN_FLIGHT=4: tối đa số request đang chờ phản hồi (1–8).
- REQUEST_TIMEOUT_MS=5000: timeout cho mỗi request.

Mỗi lần gọi log số thứ tự, kết quả, độ trễ. Cuối cùng in thống kê. Sau khi hết thời gian phát request, chờ các request còn lại hoàn tất. Số request thực tế phụ thuộc scheduler và số request đang xử lý. Kết quả mock không đại diện cho tốc độ hoặc hành vi hệ thống PTIT.

## 2. Gọi API thật một lần

Chỉ thực hiện với tài khoản của chính bạn, khi thực sự muốn đăng ký và được phép theo quy định trường. Điền ACCESS_TOKEN và SESSION_ID mới vào `.env` (không đưa lên Git, không chia sẻ file chứa bí mật). Sau đó:

```powershell
cargo run --release -- --live-once
```

Body đã hard-code trong src/main.rs:

```json
{"filter":{"id_to_hoc":"-9105041935076028014","sv_nganh":1,"is_checked":true}}
```

Chế độ thật không có vòng lặp, không tự retry và không sử dụng INTERVAL_MS / DURATION_SECONDS / MAX_IN_FLIGHT. Nếu timeout hoặc lỗi, kiểm tra kết quả đăng ký trên portal trước khi thử lại; timeout không chứng minh rằng yêu cầu chưa được ghi nhận. HTTP 200 không đủ để kết luận đăng ký thành công. Không lưu token cũ trong project.

## Kiểm tra build

```powershell
cargo check
```

Mã được tạo nhưng chưa được biên dịch/chạy trong môi trường tạo ZIP do không có Cargo/Rust. Không có request thật nào được gửi tới PTIT.
