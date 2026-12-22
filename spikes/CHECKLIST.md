# Kiểm tra bằng tay

Làm trên máy thật, với bản release. Phần kéo thả chỉ dành cho `gpui-list`: thư viện `windows-ui` chưa có kéo thả file. Ghi Đạt hoặc Trượt sau mỗi dòng, kèm chữ thật sự hiện ra nếu trượt.

## Gõ tiếng Việt (nhấn Ctrl+F để vào ô lọc)

Làm hai lượt: UniKey (Telex, bảng mã Unicode dựng sẵn) và bộ gõ Telex có sẵn của Windows.

1. Gõ `Tieengs Vieetj nhanh`, phải ra `Tiếng Việt nhanh`.
2. Xóa hết, gõ lại câu đó thật nhanh. Không được lặp hay mất chữ.
3. Đưa con trỏ vào giữa chữ `Việt`, xóa `ệ`, gõ `eej`. Phải ra lại `Việt`.
4. Gõ dở `Vie`, đổi bộ gõ, rồi gõ tiếp. Chữ đã gõ phải còn nguyên.
5. Xóa hết, giữ phím Shift và gõ `VIEETJ`. Phải ra `VIỆT`, không ra `VIEỆT`.

## Kéo thả

Chương trình chỉ kéo file nhỏ do chính nó tạo trong thư mục tạm.

1. Kéo một dòng ra Desktop. File `fm-spike-row-….txt` phải xuất hiện.
2. Kéo một dòng ra ngoài rồi nhấn Esc. Không có file mới, cửa sổ vẫn cuộn và bấm được.
3. Kéo một dòng rồi thả vào chính cửa sổ đó. Cửa sổ vẫn phản hồi.
4. Kéo một file từ Explorer vào cửa sổ. Dòng trạng thái hiện đường dẫn, file gốc còn nguyên.

## Narrator (Ctrl+Win+Enter để bật và tắt)

1. Dùng phím mũi tên trong danh sách. Narrator phải đọc tên file và vị trí, ví dụ `12 of 100000`.
2. Vào ô lọc. Narrator phải đọc `Filter by name`.
