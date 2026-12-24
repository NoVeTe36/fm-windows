# 0002: Duyệt thư mục

- Trạng thái: đã đo tốc độ đọc trên máy thật ngày 2026-12-24. Số của cửa sổ mới là **tạm**, vì lúc đo màn hình đang khóa.
- Đã kiểm tra trên máy Windows của GitHub, máy này không có card đồ họa.

## Đã biết

| Tiêu chí | Kết quả trên máy GitHub |
|---|---|
| RAM riêng khi để yên, thư mục 3 mục | 12,2 MB |
| CPU khi để yên, trung bình 5 giây | 0,3% một lõi |
| Kết nối mạng | 0 |

## Trên máy thật

i5-11300H, 34 GB RAM, SSD NVMe, màn hình 144 Hz, Defender đang bật; bản 898a7ee, thư mục 100.000 file.

| Tiêu chí | Ngưỡng | Kết quả |
|---|---|---|
| Phần đầu của danh sách, trung vị / p95 | | 0,5 / 0,5 ms |
| Đọc hết | | 47 / 104 ms |
| Sắp xếp | | 77 / 79 ms |
| Lọc sau mỗi phím | 30 ms | 8,5 / 9,3 ms |
| Dòng đầu tiên hiện ra (tạm) | 100 ms | 13 đến 86 ms |
| Đủ danh sách, đã sắp xếp (tạm) | 400 ms | 159 đến 321 ms |
| Khung hình khi cuộn, p99 / dài nhất (tạm) | 1,5 chu kỳ quét (10,4 ms), không khung nào quá 50 ms | 8,7 / 20,4 ms |
| RAM riêng khi để yên (tạm) | 80 MB | 28,3 MB |
| CPU khi để yên, ba lần (tạm) | 1% một lõi | 3,0%, 0,05% và 4,3%: **chưa đạt** |

Lúc để yên, CPU thỉnh thoảng tăng. Nguyên nhân nhiều khả năng nằm trong GPUI: luồng theo nhịp quét của nó đánh
dấu mọi cửa sổ là cần vẽ lại. Đây là suy luận từ mã nguồn, chưa được chứng minh. Sửa nó cần một bản GPUI riêng,
nên chưa làm.

Cũng chưa thử tay trên máy thật: gõ bằng UniKey, Narrator, file OneDrive chưa tải về, và lời nhắc của
Windows khi mở một file `.exe` tải từ mạng.

Đo bằng `fm-bench` và bản build có `--features bench`; cách gọi nằm trong `scripts/exercise.ps1`.
