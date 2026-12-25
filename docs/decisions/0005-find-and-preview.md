# 0005: Tìm theo tên và xem trước

- Trạng thái: đã kiểm tra trên máy Windows của GitHub. Trên máy thật mới đo phần tìm file.
- Trừ mục "Trên máy thật", số đo ở đây là của máy GitHub. Máy đó không có card đồ họa và chỉ có vài lõi CPU.

## Đã biết

| Tiêu chí | Ngưỡng | Kết quả trên máy GitHub |
|---|---|---|
| Ảnh JPEG 12 triệu điểm ảnh, thu nhỏ cho vừa khung, tính cả lúc mở tiến trình phụ | 300 ms | 40 đến 47 ms |
| Kết nối mạng lúc đang xem ảnh | 0 | 0 |
| Tiến trình phụ còn lại sau khi đóng | 0 | 0 |
| Tìm trong 20.000 file ở 40 thư mục: kết quả đầu tiên / xong, app | 100 ms / 1 s | 1,1 ms / 11,6 ms (p95 10,8 / 32,3 ms) |
| Cùng phép tìm, `dir /s /b` | | 184 ms (p95 202 ms) |

Phép tìm trên tìm chữ `a`. App tìm thấy 9.902 file, `dir` tìm thấy 5.511, vì app coi `á`, `ả`, `ạ` cũng là `a` còn
`dir` thì không. `dir` còn phải mở thêm `cmd` và in kết quả, nên thời gian của hai bên chỉ để tham khảo.

## Trên máy thật

Bản 48984ac, 2026-12-24: 100.000 file trong 5.000 thư mục con, tìm chữ `a`, mười lượt.

| Tiêu chí | Ngưỡng | Trung vị / p95 |
|---|---|---|
| Kết quả đầu tiên | 100 ms | 0,9 / 2,9 ms |
| Tìm xong | 1 s, không chậm hơn `dir /s /b` | 136 / 302 ms |
| Cùng phép tìm, `dir /s /b` | | 1.089 / 1.261 ms |

## Ảnh được giải mã ở đâu

Lỗi trong bộ đọc ảnh là đường vào quen thuộc của mã độc, và app này mở ảnh từ bất cứ đâu. Vì vậy mỗi ảnh được
giải mã trong một tiến trình riêng, là chính `fm.exe` được mở lại với tham số `--decode-picture`:

| Hàng rào | Đã thử thế nào |
|---|---|
| AppContainer không có quyền nào | Tiến trình thử mở kết nối mạng, đọc file riêng của người dùng: đều bị chặn |
| Cấm tạo tiến trình con | Thử chạy `cmd`: bị chặn |
| Chỉ thừa hưởng hai đầu ống | Ảnh đi vào, điểm ảnh đi ra, không có đường dẫn file nào |
| Job 512 MB, tự tắt khi app tắt | Đóng khung thì tiến trình biến mất trong 1 giây |
| Tối đa 5 giây cho một ảnh | Ảnh hỏng không làm treo |
| App không tin kết quả | Kích thước và số byte phải khớp với khung đã yêu cầu |

Bộ đọc là của Microsoft (WIC), được gọi đích danh theo những byte đầu của file. Bộ đọc do phần mềm khác cài vào
Windows không bao giờ được dùng.

200 ảnh hỏng sinh ra từ một seed cố định: 95 ảnh bị từ chối, số còn lại vẫn hiện được một phần. Không ảnh nào
làm app hay tiến trình phụ treo.

## PDF

- Trang đầu của PDF được vẽ bằng `Windows.Data.Pdf` có sẵn trong Windows, trong đúng tiến trình cô lập nói trên. Không có
  crate nào thêm vào, và không gọi phần mềm đọc PDF đã cài trong máy.
- App chỉ nhận về điểm ảnh và số trang. PDF có mật khẩu, hỏng, hơn 64 MB hoặc mất hơn 5 giây thì app chỉ hiện thông tin của file.
- Trên NOVETE-36, một trang A4 mất 321 đến 366 ms trong bản kiểm tra (1b8340f), tính cả lúc mở tiến trình phụ. PDF khóa
  bằng RC4, AES-128 và AES-256 đều được nhận ra.
- Trang được vẽ đúng cỡ khung, nên chữ vẫn nét. Muốn xem các trang sau thì mở file bằng Enter.

## Quyết định

- WebP và HEIF cần gói của Microsoft Store, và gói đó không chạy được trong vùng cô lập trên máy đã thử. App chỉ hiện thông tin
  của file. Không giải mã chúng ở ngoài vùng cô lập.
- Khung xem trước hiện icon chung của loại file, không lấy icon nằm trong file `.exe` hay `.ico`, vì đó cũng là
  ảnh từ bất cứ đâu. Danh sách file vẫn đọc icon nhỏ trong các file đó bằng Windows, như từ kế hoạch 3.
- App nhận ra ảnh và văn bản theo nội dung, không theo phần mở rộng.
- File chỉ có trên đám mây, liên kết và thư mục không bị đọc.
- Windows ghi một thư mục và một khóa registry tên `fm.preview` cho AppContainer. Chúng trống, và vẫn còn đó
  sau khi xóa app.
- Giữ phím mũi tên thì app chỉ đọc file mà bạn dừng lại. Nếu một máy chủ không trả lời, một luồng khác đọc
  file tiếp theo, nên khung xem trước không bị kẹt.
- Khi tìm, app không đi vào liên kết và thư mục đám mây chưa tải về. Dòng trạng thái nói rõ khi có thư mục không đọc được.

## Chưa biết

| Tiêu chí | Ngưỡng |
|---|---|
| Khung hình khi cuộn 100.000 kết quả | p99 1,5 chu kỳ quét, không khung nào quá 50 ms |
| RAM riêng với 100.000 kết quả | 80 MB |
| Văn bản 1 MB hiện ra | 100 ms |

Cũng chưa thử tay: gõ tiếng Việt vào ô tìm bằng UniKey, Narrator đọc khung xem trước, file OneDrive thật.
