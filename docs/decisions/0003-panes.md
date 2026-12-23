# 0003: Tab, hai khung, tự làm mới và icon

- Trạng thái: **chưa đo trên máy thật**. Phần đo của kế hoạch 3 chỉ chạy khi người dùng đồng ý.
- Đã kiểm tra trên máy Windows của GitHub, máy này không có card đồ họa.

## Đã biết

| Tiêu chí | Kết quả trên máy GitHub |
|---|---|
| RAM riêng khi để yên, thư mục 3 mục | 12,2 MB |
| CPU khi để yên, trung bình 5 giây | 1,2% một lõi; phần lớn các lần đo là 0%, có một lần vọt lên 15,6% |
| Kết nối mạng | 0 |
| Số handle trước và sau khi mở rồi đóng 50 tab | 405 và 405 |
| Số GDI object trước và sau khi mở rồi đóng 50 tab | 52 và 52 |
| Dòng đầu tiên / đủ danh sách, 20.000 file | 48 ms / 127 ms |
| Chuyển sang tab 20.000 file | 34 ms |
| File mới hiện ra, thư mục 20.000 file | 238 ms |
| Khung hình khi cuộn, p99 | 47,5 ms, vượt ngưỡng 25 ms; máy này vẽ bằng CPU |

CPU khi để yên ở kế hoạch 2 là 0,3%. Chưa rõ lần vọt lên đến từ app hay từ việc mở cửa sổ ngay trước đó,
nên cần đo lại trên máy thật.

Trình đọc màn hình hỏi quá sớm thì nhận được một cửa sổ trống mãi mãi: bản cũ bị 16 trong 50 lần mở, bản
này 0 trong 50 lần. Từ nay cửa sổ chỉ hiện ra khi đã sẵn sàng trả lời.

## Chưa biết

Các ngưỡng này của kế hoạch chưa được kiểm chứng, nên không được coi là đạt:

| Tiêu chí | Ngưỡng |
|---|---|
| Dòng đầu tiên / đủ danh sách, 100.000 file | 100 ms / 400 ms |
| Lọc theo từng phím | 30 ms |
| Khung hình khi cuộn, có icon | p99 1,5 chu kỳ quét, không khung nào quá 50 ms |
| Chuyển sang tab 100.000 file còn giữ bảng | 50 ms |
| File mới hiện ra, thư mục 1.000 file | 500 ms |
| RAM riêng: app trống / một danh sách 100.000 / hai khung 100.000 | 50 / 80 / 110 MB |
| CPU khi để yên, hai khung đang được theo dõi | 1% một lõi |

Các mốc thời gian của bản đo giờ tính cả lúc vẽ, nên cao hơn và không so được với số của kế hoạch 2.

Cũng chưa thử tay: gõ UniKey trong hai khung, Narrator đọc tab, rút USB an toàn khi đang xem nó, thư mục
OneDrive có file chưa tải, một thư mục WSL.

## Quyết định

- Theo dõi bằng `ReadDirectoryChangesW`, mỗi thư mục đang hiện một handle. Ổ có thể rút ra thì không giữ
  handle mà xem lại theo chu kỳ, để Windows cho rút an toàn.
- Windows không báo khi chính thư mục đang theo dõi bị đổi tên hay vào Thùng rác. Trên ổ trong máy, app tự
  kiểm tra mỗi 2 giây; trên mạng thì cần F5.
- Icon của một file `.exe` hay `.ico` chỉ được đọc từ ổ nằm trong máy và trả lời được nó nối bằng gì. Ổ ảo
  của phần mềm đồng bộ tự nhận là ổ cố định, mà đọc file ở đó có thể là tải về.
- Không nạp phần mở rộng Explorer của phần mềm khác. Loại file cần chúng thì hiện icon chung.
