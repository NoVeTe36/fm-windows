# 0002: Duyệt thư mục

- Trạng thái: đã đo trên máy thật ngày 2026-12-24. CPU khi để yên chưa đạt; cuộn trong lúc chép có một lần chưa đạt.
- Đã kiểm tra trên máy Windows của GitHub, máy này không có card đồ họa.

## Đã biết

| Tiêu chí | Kết quả trên máy GitHub |
|---|---|
| RAM riêng khi để yên, thư mục 3 mục | 12,2 MB |
| CPU khi để yên, trung bình 5 giây | 0,3% một lõi |
| Kết nối mạng | 0 |

## Trên máy thật

Laptop Core i5 đời 11, SSD NVMe, màn hình 144 Hz, cắm điện, Defender đang bật; thư mục 100.000 file. Tốc độ đọc
đo ở bản 898a7ee, cửa sổ đo ở bản 48984ac với màn hình mở khóa. Lúc đo cửa sổ, một chương trình nặng khác đang chạy và cả máy dùng
31 đến 63% CPU.

| Tiêu chí | Ngưỡng | Kết quả |
|---|---|---|
| Phần đầu của danh sách, trung vị / p95 | | 0,5 / 0,5 ms |
| Đọc hết | | 47 / 104 ms |
| Sắp xếp | | 77 / 79 ms |
| Lọc sau mỗi phím | 30 ms | 8,5 / 9,3 ms |
| Dòng đầu tiên hiện ra, ba lần | 100 ms | 15 đến 17 ms |
| Đủ danh sách, đã sắp xếp, ba lần | 400 ms | 208 đến 243 ms |
| Khung hình khi cuộn, p99 / dài nhất, ba lần | 1,5 chu kỳ quét (10,4 ms), không khung nào quá 50 ms | 7,9 / 10,2 ms |
| Khung hình khi cuộn trong lúc chép 10.000 file, hai lần | như trên | 35,0 / 35,9 ms (**chưa đạt**), rồi 8,0 / 8,7 ms |
| RAM riêng khi để yên | 80 MB | 30,2 MB |
| CPU khi để yên, ba lần 30 giây | 1% một lõi | 2,1 đến 2,2%: **chưa đạt** |
| Kết nối mạng | 0 | 0 |

CPU khi để yên được tính theo số chu kỳ CPU của tiến trình ở 3,11 GHz. `fm-bench watch` đếm theo nhịp đồng hồ của
Windows nên quá thô cho một cửa sổ để yên: cùng ba lần đó nó cho 0,5%, 2,1% và 3,6%.

Nguyên nhân nhiều khả năng nằm trong GPUI: luồng theo nhịp quét của nó đánh dấu mọi cửa sổ là cần vẽ lại. Đây là suy
luận từ mã nguồn, chưa được chứng minh ở app này. Sửa nó cần một bản GPUI riêng, nên chưa làm.

Ở lần cuộn chưa đạt, từ giây thứ bảy mọi khung cách nhau đều khoảng 34,7 ms, gần lúc cửa sổ không còn được chọn.
Lần đo lại, cửa sổ được chọn suốt và không bị chậm. Nguyên nhân chưa rõ.

Cũng chưa thử tay trên máy thật: gõ bằng UniKey, Narrator, file OneDrive chưa tải về, và lời nhắc của
Windows khi mở một file `.exe` tải từ mạng.

Đo bằng `fm-bench` và bản build có `--features bench`; cách gọi nằm trong `scripts/exercise.ps1`.
