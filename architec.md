# Kiến trúc AI của Minhland Chat

## AI học từ đâu

Minhland Chat dùng model có sẵn trên Ollama. Trong mã nguồn ứng dụng, dữ liệu được chuẩn bị để model đọc lúc soạn tin. Ứng dụng lưu hồ sơ khách và tạo chỉ mục tìm kiếm. Các thao tác này không cập nhật trọng số model hay chạy fine-tuning.

Ở thời điểm kiểm tra, `ai.json` đang chọn Ollama tại `127.0.0.1:11434`, dùng `qwen4:35b-a3b` để soạn tin và `bge-m3:latest` để tạo vector tìm kiếm. Cấu hình `think` đang ở `off`. Kho dữ liệu ứng dụng có 5 thư mục dự án. Từng tài khoản có danh sách dự án riêng, nên số dự án một tài khoản dùng để trả lời có thể ít hơn. [Cấu hình và kết nối model](multiz-source-0.3.4/multiz/src/ai.rs)

| Nguồn | AI dùng như thế nào |
| --- | --- |
| Prompt hệ thống và cấu hình tài khoản | Xác định vai trò, giọng nhắn, cách xưng hô, giới hạn độ dài, thông tin người bán và điều kiện bàn giao. |
| Tin nhắn Zalo gần đây | Hiểu khách đang hỏi gì và các từ như “căn đó”, “giá này” đang chỉ nội dung nào. |
| Hồ sơ riêng của khách | Nhớ nhu cầu, ngân sách, thời điểm mua và ghi chú từ các lượt trước. Mỗi hội thoại có hồ sơ riêng theo tài khoản Zalo. |
| Kho tài liệu dự án | Tìm dữ kiện như mã căn, giá, diện tích và chính sách có trong tài liệu đã nạp. |
| Kho kịch bản tư vấn | Lấy ví dụ về cách hỏi thêm, giải thích hoặc xử lý phản đối trong hội thoại. |
| Kho mẫu chào bán | Cho AI tham khảo bố cục và giọng văn khi soạn tin chiến dịch. |

App đọc `ai-system-prompt.md` trong `%LOCALAPPDATA%\MinhlandChat` nếu có nội dung, và dùng bản đóng gói khi tệp thiếu hoặc trống. Cấu hình riêng của từng tài khoản được ghép thêm khi soạn tin. [Đọc prompt hệ thống](multiz-source-0.3.4/multiz/src/bot.rs)

## Dữ liệu được đưa vào AI như thế nào

### Tài liệu dự án

1. Khi thêm tài liệu vào **Database dự án**, app chuẩn hóa văn bản rồi chia thành các đoạn có phần chồng lấn. Tiêu đề tài liệu và tên mục được gắn vào nội dung dùng để lập chỉ mục.
2. Ollama dùng `bge-m3:latest` để tạo vector. App lưu văn bản và thông tin dự án vào `project.json`, lưu vector vào `vectors.bin` trong `%LOCALAPPDATA%\MinhlandChat\projects\<mã-dự-án>\`.
3. Khi khách hỏi, app tạo vector cho câu hỏi rồi kết hợp hai thứ hạng bằng RRF. So khớp ngữ nghĩa bằng cosine giúp tìm được đoạn diễn đạt khác câu hỏi. BM25 giúp bắt tên riêng, từ khóa và mã căn chính xác hơn. App đưa các đoạn phù hợp vào `RAG_CONTEXT` của lượt soạn tin.

Thư mục `du-lieu-du-an` trong workspace chứa tài liệu gốc. Luồng trả lời tra trong kho đã nạp của ứng dụng. Để dữ liệu mới xuất hiện trong câu trả lời, tài liệu cần được nạp vào Database dự án và dự án cần được chọn cho tài khoản đó. [Luồng nạp và truy xuất](multiz-source-0.3.4/multiz/src/database_du_an/mod.rs) · [Xếp hạng kết quả](multiz-source-0.3.4/multiz/src/database_du_an/search.rs) · [Lưu trữ](multiz-source-0.3.4/multiz/src/database_du_an/store.rs)

### Kịch bản tư vấn và mẫu chào bán

- `tach_kich_ban.py` đọc tài liệu Word trong `trainingAI`, tách lượt thoại và các nhánh kết cục. Giá, diện tích, tỷ lệ và các dữ kiện giả định được thay bằng ô như `[SỐ TIỀN]` hoặc `[DIỆN TÍCH]`.
- `viet_lai_zalo.py` dùng Ollama để rút gọn lời của sale, lưu bản viết lại và tạo CSV để duyệt. Đây là bước chuẩn bị dữ liệu. Tệp xuất `kich_ban_zalo.jsonl` cần được đưa vào đúng nơi app đọc nếu muốn sử dụng các sửa đổi mới.
- Mã nguồn đóng gói sẵn 180 bản ghi tư vấn trong `res/kich-ban.jsonl` và 10 mẫu chào bán trong `res/mau-chao-ban.jsonl`. App ưu tiên tệp cùng tên trong `%LOCALAPPDATA%\MinhlandChat` nếu có. Khi kiểm tra, thư mục dữ liệu chưa có tệp ghi đè `kich-ban.jsonl`.
- Khi trả lời tin nhắn riêng, app có thể lấy tối đa 3 tình huống gần nhất để minh họa **cách xử lý**. Kho này có chỉ mục `kich-ban-index.json` và có thể rơi về tìm từ khóa BM25 khi chưa có vector. Bộ kiểm tra số liệu không tính kịch bản là nguồn dữ kiện.

[Tách kịch bản](kho-kich-ban/tach_kich_ban.py) · [Viết lại theo kiểu Zalo](kho-kich-ban/viet_lai_zalo.py) · [Truy xuất kịch bản](multiz-source-0.3.4/multiz/src/playbook.rs) · [Đọc mẫu chào bán](multiz-source-0.3.4/multiz/src/campaign.rs)

### Hồ sơ khách qua nhiều lượt chat

Sau một lượt AI trả về dữ liệu có cấu trúc, app có thể cập nhật tên, nhu cầu, ngân sách, thời điểm mua, ghi chú và mức độ quan tâm. Hồ sơ nằm tại `%LOCALAPPDATA%\MinhlandChat\profiles\<tài-khoản>\ai-memory\<hội-thoại>.json`. Lượt sau app đọc lại hồ sơ và đưa vào prompt cùng tin mới. Ví dụ, nếu khách đã nói ngân sách ở lượt trước, thông tin đó có thể được dùng khi khách hỏi tiếp “căn nào hợp với anh?”. [Cấu trúc và cập nhật hồ sơ](multiz-source-0.3.4/multiz/src/memory.rs)

## Từ tin nhắn của khách đến câu trả lời

```mermaid
flowchart TD
    A[Khách nhắn trên Zalo] --> B[App gom tin mới và đọc lịch sử gần]
    B --> C[Đọc hồ sơ khách và tìm đoạn tài liệu liên quan]
    C --> D[Ghép prompt tài khoản và kịch bản phù hợp]
    D --> E[Ollama soạn trả lời và thông tin hồ sơ]
    E --> F[App kiểm tra số liệu và quyết định bàn giao]
    F --> G[Điền bản nháp, gửi tự động hoặc báo người dùng]
    F --> H[Lưu thông tin hồ sơ cho lượt sau]
```

1. **Nhận tin.** Tài khoản cá nhân đọc Zalo Web qua Chrome DevTools cục bộ. Với Zalo OA, app đọc hội thoại qua API chính thức. Cả hai gọi chung hàm soạn trả lời `generate()`.
2. **Ghép ngữ cảnh.** App lấy các tin khách vừa nhắn, một phần lịch sử gần đây, hồ sơ, danh mục dự án và các đoạn truy xuất được. Nếu câu hỏi quá ngắn, app có thể bổ sung tin trước vào truy vấn. Khi prompt quá dài so với cửa sổ ngữ cảnh, app có thể rút bớt lịch sử, kịch bản hoặc đoạn tài liệu.
3. **Soạn câu trả lời.** Model được yêu cầu trả dữ liệu có cấu trúc, gồm `reply_messages`, thông tin cập nhật hồ sơ, mức độ quan tâm, đề nghị bàn giao và ảnh nếu phù hợp. App dùng trường `reply_messages` để lấy nội dung gửi cho khách.
4. **Kiểm tra.** App có thể yêu cầu soạn lại khi JSON sai, có số liệu không tìm thấy trong nguồn hoặc có dấu hiệu lấy số của dự án này gán cho dự án khác. Nếu số liệu vẫn sai, app lọc câu chứa số đó. Các quy tắc phát hiện một số lời hứa về giữ căn, nhận cọc, hợp đồng hoặc giao dịch để chuyển người dùng xử lý. Đây là kiểm tra theo quy tắc, nên vẫn có thể bỏ sót lỗi diễn đạt hoặc dữ kiện ngoài phạm vi kiểm tra.
5. **Quyết định gửi.** Ở chế độ **Chỉ gợi ý**, Zalo Web được điền bản nháp, còn OA lưu bản nháp để duyệt. Ở chế độ **Tự động**, ứng dụng có thể gửi theo cấu hình. Trước khi gửi trên Zalo Web, app kiểm tra lại hội thoại, ô nhập và trạng thái trả lời. Nếu cần bàn giao, chế độ tự động dừng gửi câu đó và báo người dùng. Chat riêng tư được nhận diện theo lịch sử và có thể được loại khỏi luồng trả lời.

[Prompt mặc định](multiz-source-0.3.4/multiz/res/ai-system-prompt.md) · [Ghép ngữ cảnh, kiểm tra và gửi](multiz-source-0.3.4/multiz/src/bot.rs) · [Luồng Zalo OA](multiz-source-0.3.4/multiz/src/oa_bot.rs)

## Chiến dịch kết bạn và tin nhắn đầu tiên

Chiến dịch dùng một luồng soạn riêng trước khi khách trả lời. `campaign.rs` đưa tên người gửi, mục tiêu, tài liệu dự án đã chọn, thông tin liên hệ có sẵn và mẫu chào phù hợp vào prompt. Model trả hai trường JSON.

| Trường | Nội dung |
| --- | --- |
| `friend_request` | Lời chào ngắn đi kèm lời mời kết bạn, tối đa 150 ký tự theo giới hạn ứng dụng. |
| `first_message` | Tin nhắn mở đầu, có thể là lời làm quen ngắn hoặc nội dung tư vấn chi tiết tùy cấu hình chiến dịch. |

App làm sạch bản nháp, kiểm tra số liệu và chỉnh cách gọi khi có thông tin từ hồ sơ Zalo. Bản sửa trong mã nguồn có lời chào theo mẫu khi phần `friend_request` do model trả về bị trống. Sau đó app tìm người theo số điện thoại, kiểm tra nút kết bạn và gửi lời mời nếu đủ điều kiện. Bước gửi tin nhắn đầu được xử lý riêng. Vì vậy, trạng thái **Đã nhắn** có thể xuất hiện trong lúc lời mời còn chờ gửi bù hoặc chưa được Zalo xác nhận. [Soạn chiến dịch](multiz-source-0.3.4/multiz/src/campaign.rs) · [Gửi lời mời và tin đầu](multiz-source-0.3.4/multiz/src/campaign_bot.rs)

Ví dụ dưới đây là nguyên văn đầu ra từ lần gọi thử `qwen4:35b-a3b` qua Ollama trên máy, dùng yêu cầu mẫu riêng với tên người gửi Quang và dự án Vinhomes Saigon Park. Đây là bản nháp chưa gửi qua Zalo.

> Chào anh, em là Quang tư vấn dự án Vinhomes Saigon Park. Em xin phép kết bạn để hỗ trợ anh tốt hơn ạ!
