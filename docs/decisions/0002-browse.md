# 0002: Duyệt thư mục

- Trạng thái: **chưa đo trên máy thật**. Người dùng chọn bỏ qua phần đo của kế hoạch 2 ngày 2026-12-23.
- Đã kiểm tra trên máy Windows của GitHub, máy này không có card đồ họa.

## Đã biết

| Tiêu chí | Kết quả trên máy GitHub |
|---|---|
| RAM riêng khi để yên, thư mục 3 mục | 12,2 MB |
| CPU khi để yên, trung bình 5 giây | 0,3% một lõi |
| Kết nối mạng | 0 |

## Chưa biết

Các ngưỡng này của kế hoạch chưa được kiểm chứng, nên không được coi là đạt:

| Tiêu chí, thư mục 100.000 file | Ngưỡng |
|---|---|
| Dòng đầu tiên hiện ra, đã đọc trước đó | 100 ms |
| Đủ danh sách, đã sắp xếp | 400 ms |
| Lọc sau mỗi phím | 30 ms |
| Khung hình khi cuộn, p99 | 1,5 chu kỳ màn hình, không khung nào quá 50 ms |
| RAM riêng | 80 MB |

Cũng chưa thử tay trên máy thật: gõ bằng UniKey, Narrator, file OneDrive chưa tải về, và lời nhắc của
Windows khi mở một file `.exe` tải từ mạng.

Đo bằng `fm-bench` và bản build có `--features bench`; cách gọi nằm trong `scripts/exercise.ps1`.
