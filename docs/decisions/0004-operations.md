# 0004: Chép, chuyển, xóa, đổi tên

- Trạng thái: đã đo tốc độ chép trên máy thật ngày 2026-12-24, và đổi cách chép file nhỏ sau đó.
- Đã kiểm tra trên máy Windows của GitHub, với một ổ FAT32 và một ổ NTFS nhỏ được tạo riêng cho bài thử.

## Đã biết

| Tiêu chí | Kết quả trên máy GitHub |
|---|---|
| Chép 1.000 file 4 KB, trung vị 10 lần, app / `robocopy /MT:16` | 566 ms / 464 ms, chậm hơn 22% |
| Cùng phép đo, p95 | 938 ms / 757 ms |
| Khung hình khi cuộn 20.000 mục, không chép, p99 / dài nhất | 63 ms / 63 ms |
| Khung hình khi cuộn trong lúc chép 10.000 file, p99 / dài nhất | 166 ms / 177 ms |

Máy này vẽ cửa sổ bằng CPU, và việc chép cũng dùng CPU đó, nên số khung hình không nói được gì về máy thật.
Tốc độ chép ở đây cũng không nói được gì về máy thật, như phần dưới cho thấy.

Bài thử trên cửa sổ thật đã qua: chép ba file sang khung kia, trả lời câu trùng tên, bỏ một file vào Thùng
rác, đổi tên và tạo thư mục. Sau mỗi bước, file trên đĩa được kiểm tra.

## Chép nhiều file nhỏ trên máy thật

Laptop Core i5 đời 11, SSD NVMe, Defender đang bật, 10.000 file 4 KB, trung vị:

| Cách chép | Thời gian |
|---|---|
| `robocopy /MT:16` | 2,2 đến 2,3 s |
| Bản 898a7ee: Windows chép vào tên tạm, rồi đổi tên | 6,9 s |
| App tự đọc và ghi vào tên tạm, rồi đổi tên | 6,3 s |
| App ghi thẳng vào tên thật, 12 luồng | 3,1 s |

Cách mới nhanh gấp 2,2 lần bản đầu, nhưng vẫn mất 1,40 và 1,47 lần thời gian của robocopy trong hai lần đo, nên
**chưa đạt ngưỡng 1,20**. Lượt chậm cũng chưa đều: p95 là 4,4 và 5,4 s, của robocopy là 2,9 và 2,6 s. Chưa rõ vì sao.

Phần chậm là bước đổi tên: nó khiến Windows và Defender xem lại từng file. Người dùng đã chọn ghi thẳng vào tên
thật, nhưng chỉ với file nhỏ ở ổ trong máy. Cách này dùng khi đủ các điều sau, còn lại vẫn dùng tên tạm:

- File không quá 1 MB, không có luồng phụ, không nén hay mã hóa, không phải file đám mây.
- Nơi đến là ổ SSD trong máy, chưa có gì trùng tên, và đây là chép chứ không phải chuyển.

Từ lúc được tạo cho đến khi đủ nội dung, file mang dấu "xóa khi đóng" của Windows. Nếu app lỗi, bị tắt hay bị
giết, Windows tự xóa phần dở dang; bài thử `a_killed_copy_leaves_no_part_of_a_file` giết app 30 lần để kiểm
tra. Còn lại một rủi ro: nếu **mất điện** giữa chừng, một file dở dang có thể mang tên thật.

## Thùng rác

Windows có thể xóa hẳn dù chương trình yêu cầu đưa vào Thùng rác. Đã thử trên ổ NTFS 128 MB:

| Trường hợp | Windows tự làm | App làm |
|---|---|---|
| File lớn hơn sức chứa của Thùng rác | Báo trước là sẽ giữ, rồi xóa hẳn | Hỏi trước khi xóa hẳn |
| Thư mục lớn hơn sức chứa | Báo trước là sẽ giữ, rồi xóa từng file | Hỏi trước khi xóa hẳn |
| Thùng rác đang đầy, file vừa sức chứa | Có lúc gặp lỗi rồi xóa hẳn | Thử lại một lần, lần này Windows dọn chỗ và giữ file |
| Thùng rác bị tắt | Báo trước là sẽ xóa | Hỏi trước khi xóa hẳn |
| Mạng, WSL, đường dẫn từ 260 ký tự | Không thử | Hỏi trước khi xóa hẳn, không gọi Windows |

Vì lời báo trước không đáng tin, app dùng cờ `FOF_WANTNUKEWARNING` để Windows phải hỏi trước khi xóa hẳn.
App tự đóng hộp thoại đó, tức là trả lời "không", rồi hỏi bằng câu hỏi của mình. File chỉ mất khi người dùng
chọn "Xóa hẳn".

## So với robocopy

Cùng một cây dữ liệu, `robocopy /E /COPY:DAT /DCOPY:DAT` và app cho ra kết quả giống nhau: tên, nội dung, giờ
tạo và giờ sửa, thuộc tính, luồng phụ. Những khác biệt có chủ ý:

- Trùng tên thì app hỏi, robocopy chép đè.
- App không đi vào junction và symlink. Robocopy mặc định đi vào junction.
- File đang được chương trình khác mở để ghi thì app báo lỗi, không chép một bản có thể dở dang.
- App đặt tên tạm cho đến khi chép xong, trừ file nhỏ ở ổ SSD trong máy. Robocopy luôn ghi thẳng vào tên thật.
- App không chép luồng phụ của thư mục. Khi chuyển sang ổ khác, app hỏi trước vì bản gốc sẽ mất.
- Liên kết được tạo lại ở nơi đến, nhưng không giữ giờ và thuộc tính riêng của chính liên kết.
- Quyền riêng của thư mục và cờ phân biệt chữ hoa của thư mục không được chép theo.

## Chưa biết

Các ngưỡng này của kế hoạch chưa được kiểm chứng, nên không được coi là đạt:

| Tiêu chí | Ngưỡng |
|---|---|
| Khung hình khi cuộn trong lúc chép | p99 1,5 chu kỳ quét, không khoảng nào quá 50 ms |
| RAM riêng khi chép 100.000 file | 80 MB |
| CPU khi tác vụ đã xong | Gần 0% |

Cũng chưa thử tay: dán qua lại với Explorer, khôi phục từ Thùng rác của Windows, đổi tên bằng bộ gõ tiếng
Việt, rút USB trong lúc chuyển. Chưa thử với SMB và WSL thật.

## Quyết định

- `fm-bench copy` tính cả thời gian khởi động của `robocopy.exe`, vì người dùng nó cũng phải chờ như vậy.
- Bản sao không được đọc lại để so nội dung, chỉ so kích thước.
- File tạm `~fm-….tmp` còn sót sau khi mất điện không được tự xóa, vì không chắc nó là của ai. Nếu mất điện
  trong lúc chuyển sang ổ khác, file đó có thể là bản đầy đủ duy nhất, nên hãy xem trước khi xóa.
- File mà chính tác vụ vừa đưa đến không bao giờ bị thay thế, kể cả khi đã chọn "Thay thế" cho mọi trường
  hợp. File sau được giữ bên cạnh với một con số.
- Khi "Thay thế", app so lại file cũ ngay trước khi thay. Giữa hai bước đó vẫn còn một khe rất nhỏ mà chương
  trình khác có thể đặt một file mới vào, vì Windows không có lệnh gộp cả hai.
- Đổi tên và tạo thư mục không xếp hàng. Một tác vụ đang chờ chỉ nhớ đường dẫn, nên nếu bạn đổi tên file rồi
  đặt file khác vào đúng tên đó, tác vụ sẽ làm với file mới. Xóa hẳn vẫn hỏi trước khi làm.
- Tác vụ bỏ vào Thùng rác không có nút "Tạm dừng", vì Windows không dừng giữa chừng được.
