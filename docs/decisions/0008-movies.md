# 0008: Xem video trong khung xem trước

- Trạng thái: người dùng duyệt kế hoạch 7 ngày 2026-12-26.

## Đã chọn

- **Video được giải mã trong hộp cách ly**, như ảnh và PDF: `fm.exe --decode-movie`, trong AppContainer không có quyền
  gì, không mạng, không mở được tiến trình con, tối đa 512 MB. Tiến trình đó nhận đúng một handle chỉ đọc của file đang
  xem. Nó không có đường dẫn và không mở được file khác.
- Trong hộp dùng Media Foundation có sẵn của Windows, giải mã bằng CPU. Driver card đồ họa không tham gia.
- App chỉ nhận hình BGRA và tiếng dạng số, kiểm tra kích thước và độ dài của từng phần trước khi dùng. Hình lớn hơn
  1280 × 720 được thu nhỏ ngay trong hộp.
- **Không tự phát.** Lúc đầu chỉ có hình đầu tiên, và file đã được đóng lại. Bấm phát thì file mới được mở, phát hết thì
  đóng. Đang phát hoặc đang tạm dừng ở giữa thì file còn mở.
- Tiếng phát bằng WASAPI ở chế độ chung, từ một luồng riêng. Hình theo đồng hồ của máy, tiếng lệch quá 40 ms thì được
  chỉnh lại. Hình đến chậm hơn nửa giây thì cả hai cùng đợi.
- Hàng đợi ngắn (5 hình, 2 giây tiếng). Không ai lấy thì tiến trình phụ tự nghỉ vì ống dẫn đã đầy.
- Tua: Media Foundation chỉ bắt đầu được ở một số hình, nên tiến trình phụ bỏ qua các hình trước chỗ cần đến. Khi kéo,
  app đợi hình của chỗ trước rồi mới sang chỗ mới nhất.
- File MKV có khi ghi số hình mỗi giây chỉ bằng một nửa, và Windows bỏ bớt hình theo số đó. Tiến trình phụ đo khoảng
  cách của 32 hình đầu và sửa lại.

## Giới hạn

- Xem được loại nào là do Windows trên máy: MP4, MOV, WMV, AVI và MKV với H.264 thì được. HEVC và AV1 tùy máy. Không
  giải mã được thì app nói vậy và để mở bằng app khác, không mời mua gói nào.
- Đổi thiết bị âm thanh khi đang phát thì tiếng còn ở thiết bị cũ đến lần phát sau, trừ khi thiết bị cũ bị rút ra.
- Nút phát, tua và tắt tiếng chỉ dùng được bằng chuột.
- Chưa đo RAM và CPU khi phát.
