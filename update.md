# Đề xuất nâng cấp kiến trúc AI của Minhland Chat

Tài liệu này mô tả thiết kế đề xuất và tiêu chí nghiệm thu. Kiến trúc đang chạy được ghi trong [architec.md](architec.md).

Bản nâng cấp đầu tiên đã tích hợp vào mã nguồn luồng trả lời chat riêng trên Zalo Web và OA. App thêm hướng dẫn suy luận vào một lượt soạn, đọc `decision.action` và `decision.source_ids`, ghi nhận hành động và số thứ tự nguồn hợp lệ, đồng thời giới hạn lượt hỏi làm rõ ở một câu hỏi. Khi gặp yêu cầu dừng liên hệ rõ ràng, app lưu trạng thái trong hồ sơ, dừng lịch chăm khách có liên quan và bỏ tin đang chờ của hội thoại. Tin mẫu đã duyệt vẫn lấy từ kho kịch bản hiện có. Các mục về quản lý phiên bản tài liệu, hồ sơ có nguồn theo từng trường và giao diện duyệt mẫu mô tả các bước nâng cấp tiếp theo.

[Luồng trả lời chung](multiz-source-0.3.4/multiz/src/bot.rs) · [Quy tắc suy luận và định dạng quyết định](multiz-source-0.3.4/multiz/src/reply_reasoning.rs)

## Mục tiêu

Giữ `qwen4:35b-a3b` để soạn tin và `bge-m3:latest` để tìm tài liệu trong lần triển khai đầu. Ưu tiên để AI nhớ đúng thông tin khách đã xác nhận, chọn đúng tài liệu còn hiệu lực và sử dụng lại những cách trả lời đã được người dùng duyệt. Giữ cùng cấu hình model khi đo bản hiện tại và bản nâng cấp để biết thay đổi nào thực sự cải thiện kết quả.

| Điểm cần cải thiện | Hành vi mong muốn |
| --- | --- |
| Hồ sơ hiện gộp giá trị mới do model trích xuất | Biết mức ngân sách đến từ tin nào, khi nào khách đổi ý và khoản tiền đó là vốn tự có hay tổng giá căn. |
| Kho dự án có tên tài liệu và mục nhưng chưa có trường phiên bản, hiệu lực | Khi có nhiều bảng giá hoặc chính sách, ưu tiên bản đúng dự án, đúng mã căn và còn hiệu lực. |
| Mã kiểm tra số có xuất hiện trong nguồn | Kiểm tra thêm đơn vị, đối tượng và điều kiện áp dụng. Giá của căn A cần được đối chiếu với nguồn của căn A. |
| Kho mẫu đã có dữ liệu soạn sẵn | Đưa câu người dùng sửa hoặc duyệt vào kho mẫu sau khi xác nhận. Theo dõi được ví dụ nào đang được AI dùng. |

[Hồ sơ hiện tại](multiz-source-0.3.4/multiz/src/memory.rs) · [Cấu trúc tài liệu](multiz-source-0.3.4/multiz/src/database_du_an/store.rs) · [Kiểm tra câu trả lời](multiz-source-0.3.4/multiz/src/bot.rs) · [Kho mẫu](multiz-source-0.3.4/multiz/src/playbook.rs)

## Luồng xử lý đề xuất

```mermaid
flowchart TD
    A[Tin mới và lịch sử gần] --> B[Hiểu ý khách và xác định điều còn chưa rõ]
    M[Hồ sơ có nguồn và thời điểm] --> B
    B --> C[Tra dự án, mã căn và tài liệu có hiệu lực]
    B --> D[Tìm ví dụ tư vấn đã duyệt]
    C --> P[Chọn cách đáp và bước tiếp theo]
    D --> P
    P --> E[Ollama soạn tin nhắn và gắn nguồn cho dữ kiện]
    E --> F[Kiểm tra câu trả lời, dữ kiện và điều kiện gửi]
    F --> G[Gửi, điền bản nháp hoặc chuyển người dùng]
    G --> H[Người dùng duyệt hoặc sửa bản nháp]
    H --> I[Ẩn thông tin khách và duyệt để tái sử dụng]
    I --> D
    A --> J[Xác thực thông tin mới từ lời khách]
    J --> M
```

## Kiến trúc suy luận nhiều tầng

AI cần hiểu **khách đang muốn giải quyết chuyện gì ở lượt này**, chọn cách đáp rồi mới viết câu chữ. Sáu tầng dưới đây là các bước xử lý của ứng dụng. Với ca thông thường, các bước có thể chạy trong một lượt gọi model soạn tin, kết hợp với kiểm tra bằng mã Rust.

```mermaid
flowchart TD
    A["Khách nhắn trên Zalo"] --> B["1. Hiểu mạch chat<br/>Khách đang hỏi gì? Đang nói tới căn nào?"]
    M["Lịch sử chat và hồ sơ khách"] --> B
    B --> C["2. Hiểu nhu cầu<br/>Điều gì khách đã nói rõ? Điều gì còn mơ hồ?"]
    C --> D["3. Đối chiếu dữ kiện<br/>Đúng dự án, đúng mã căn, đúng chính sách"]
    R["Kho tài liệu dự án"] --> D
    D --> E["4. Chọn cách đáp<br/>Trả lời ngay, hỏi một câu hay bàn giao?"]
    K["Ví dụ tư vấn đã duyệt"] --> E
    E --> F["5. Viết tin nhắn<br/>Đúng giọng, gọn và tự nhiên"]
    F --> G["6. Kiểm tra trước khi gửi<br/>Đúng ý, đúng số liệu, tránh hỏi lặp"]
    G --> H["Gửi tự động hoặc điền bản nháp"]
    G --> I["Hỏi khách thêm một chi tiết"]
    G --> J["Chuyển người dùng xử lý"]
    H --> L["Người dùng sửa và duyệt làm mẫu"]
    L --> K
```

| Tầng | Việc cần làm | Kết quả chuyển sang tầng sau |
| --- | --- | --- |
| 1. Hiểu mạch hội thoại | Đọc tin mới cùng các lượt ngay trước, nhận diện câu trích dẫn, lời hứa trước đó và đối tượng mà khách gọi là “căn đó”, “bên kia”. Nếu một tin có nhiều ý, tách câu cần trả lời ngay khỏi những chi tiết chỉ làm bối cảnh. | Câu hỏi chính và phụ, căn hoặc dự án liên quan, mã tin làm căn cứ. |
| 2. Hiểu nhu cầu và mức chắc chắn | Tách điều khách nói rõ khỏi điều có thể suy ra. “Giá hơi căng” có thể là lo tổng giá, khoản trả ban đầu hoặc giá trị so với lựa chọn khác. “Để anh bàn thêm” chưa đủ để kết luận khách từ chối hay đồng ý. | Điều đã xác nhận, khả năng cần phân biệt và thông tin còn thiếu. |
| 3. Đối chiếu dữ kiện | Lấy nguồn đúng dự án, mã căn và thời điểm. So sánh theo tiêu chí khách đã nêu như tổng giá, khoản cần đóng trước hay quãng đường đi làm. Nếu có nhiều phương án, nêu điểm đánh đổi cụ thể trong phạm vi dữ liệu có sẵn. | Dữ kiện dùng được, nguồn và điểm chưa thể kết luận. |
| 4. Chọn cách đáp | Trả lời ngay phần đã rõ. Nếu còn một điểm có thể đổi hướng tư vấn, hỏi đúng một câu để phân biệt. Khi khách đang phân vân, ghi nhận băn khoăn rồi đề xuất bước nhỏ phù hợp. Khi khách yêu cầu dừng liên hệ, dừng chăm sóc và ghi nhận theo từng hội thoại. | Hành động, thứ tự các ý, câu hỏi tiếp theo nếu cần. |
| 5. Viết theo nhịp chat Zalo | Đặt thông tin khách cần lên trước, dùng cách xưng hô đã xác nhận và bám cách người dùng nhắn. Chỉ thêm câu hỏi hoặc đề nghị bước tiếp theo nếu nó giúp quyết định. Với khách nhắn ngắn, ưu tiên trả lời gọn và có thể mở rộng khi được hỏi. | Bản nháp gửi khách. |
| 6. Kiểm tra trước khi gửi | Kiểm tra đã trả lời đúng trọng tâm, có lặp câu hỏi đã được trả lời, có áp đặt ý định hoặc có thêm lời hứa ngoài khả năng của app hay không. Đối chiếu dữ kiện và giới hạn gửi theo từng kênh. | Gửi, điền bản nháp, hỏi lại hoặc chuyển người dùng. |

### Chọn cách đáp để khách dễ nói tiếp

| Tin của khách | Cách đáp mẫu |
| --- | --- |
| “Giá hơi căng em ơi.” | “Dạ, phần anh thấy căng là tổng giá hay khoản cần đóng ban đầu ạ? Em lọc lại theo đúng phần anh đang cân nhắc.” |
| “Bên kia báo rẻ hơn.” | “Dạ, anh gửi em mã căn hoặc bảng giá bên kia nhé. Em đối chiếu xem hai bên đang tính cùng loại căn và cùng các khoản chưa ạ.” |
| “Để anh hỏi vợ đã.” | “Dạ anh cứ bàn với chị trước nhé. Nếu hai anh chị cần cân nhắc, em có thể gửi bản tóm tắt những điểm mình vừa trao đổi để anh chị dễ xem ạ.” |
| “Anh có 4 tỷ tiền mặt. Nếu vay thêm thì mỗi tháng trả bao nhiêu?” | “Dạ, em ghi nhận 4 tỷ là vốn tự có. Anh đang tính vay cho căn nào ạ? Có giá căn và phương án vay cụ thể thì em mới tính được khoản trả mỗi tháng.” |
| “Em nói ngắn thôi, căn này có hợp với anh không?” | Khi đã đủ dữ liệu, nêu kết luận trước, kèm một lý do hợp và một điểm cần cân nhắc. Ví dụ với dữ liệu giả định đã xác minh: “Dạ, căn này hợp tầm giá anh đặt ra. Điểm anh cần cân nhắc là thời gian đi làm, vì mình đang ưu tiên ở gần chỗ làm ạ.” |
| “Anh chưa có nhu cầu, đừng nhắn nữa.” | “Dạ em hiểu rồi ạ. Em sẽ dừng nhắn về dự án.” App ghi nhận yêu cầu dừng liên hệ để lần chăm sóc sau không tự gửi. |

Các câu trên minh họa cách chọn câu đáp. Nếu khách đã nói rõ khoản cần đóng ban đầu hoặc mã căn trong lịch sử, AI dùng thông tin đó ở lượt hiện tại, tránh hỏi lại. Các ví dụ giả định chỉ dùng cho kiểm thử.

### Tích hợp vào luồng hiện tại

- Trong `generate()`, lấy mã tin và vai trò người gửi cùng văn bản. Trả về một bản quyết định ngắn có các trường `intent`, `evidence_ids`, `missing_fact`, `action`, `claim_sources` và `reply_messages`. Giao diện có thể hiện hành động và nguồn để người dùng kiểm tra. Tin Zalo chỉ lấy nội dung đã duyệt từ `reply_messages`.
- Ca đơn giản dùng thông tin đã xác nhận và gọi model soạn một lượt. Ca có nhiều căn, nhiều câu hỏi đan xen hoặc nguồn mâu thuẫn có thể dùng một lượt phân tích ngắn trước khi soạn. Chỉ gọi thêm nếu còn khả năng giải quyết câu hỏi trong ngân sách thời gian. Chia sẻ giới hạn gọi lại với bước kiểm tra dữ kiện để tránh các vòng sửa nối tiếp nhau. Khi vẫn thiếu chứng cứ, chuyển sang hỏi rõ hoặc gợi ý người dùng xử lý.
- Chọn ví dụ từ `playbook.rs` theo **ý định và cách xử lý**. Các câu cùng nhắc “giá” có thể cần cách đáp khác nhau tùy khách đang hỏi bảng giá, so sánh hai căn hay lo phần tiền phải đóng. Phiên bản đầu dùng model Ollama hiện tại, giữ hàng đợi soạn tin của app và triển khai trước ở chế độ **Chỉ gợi ý** cho một tài khoản.

[Ghép ngữ cảnh, giọng chat và soạn tin](multiz-source-0.3.4/multiz/src/bot.rs) · [Chọn ví dụ tư vấn](multiz-source-0.3.4/multiz/src/playbook.rs) · [Hàng đợi AI](multiz-source-0.3.4/multiz/src/ai.rs)

## Nâng cấp dữ liệu, kiểm tra và phản hồi người dùng

### 1. Nhớ đúng từng khách và cập nhật khi khách đổi ý

- Nâng cấp `memory.rs` để mỗi thông tin quan trọng có giá trị, loại thông tin, mã tin nguồn, thời điểm ghi nhận và trạng thái `đã xác nhận`, `suy ra` hoặc `đã thay thế`. Tách **vốn tự có**, **tổng giá căn**, **khoản vay** và **mức trả hàng tháng** thành các trường riêng có đơn vị.
- Model đề xuất cập nhật và chỉ rõ tin nhắn làm căn cứ. App đối chiếu tin đó thuộc đúng hội thoại và do khách gửi. Mức tiền nêu dưới dạng giả định hoặc câu hỏi được giữ dưới dạng ngữ cảnh. Khi khách xác nhận mức mới rõ ràng, giữ dấu vết của mức cũ nhưng chỉ đưa mức mới vào phần hồ sơ đang dùng. Nếu vẫn mâu thuẫn, hỏi lại đúng chỗ còn thiếu.
- Dùng khóa tài khoản và ID hội thoại ổn định. Mỗi mã tin chỉ áp dụng một lần để việc chạy lại hoặc nhận trùng sự kiện không tạo thêm bản ghi. Hồ sơ JSON cũ vẫn đọc được và các trường cũ được đánh dấu chưa có nguồn. Ghi hồ sơ theo từng hội thoại bằng thao tác thay thế tệp an toàn khi cập nhật thành công.

### 2. Tìm đúng dự án, đúng căn, đúng chính sách

- Thêm vào tài liệu các trường `project_id`, `document_id`, `revision`, `document_type`, ngày bắt đầu và ngày kết thúc hiệu lực nếu có. Cho phép đánh dấu bản đã thay thế. Tài liệu cũ thiếu thông tin hiệu lực vẫn dùng được để tham khảo mô tả chung. Dữ kiện nhạy với thời gian như giá, giỏ hàng và chính sách cần nguồn còn hiệu lực trước khi tự gửi.
- Nhận diện dự án và mã căn từ tin mới, lịch sử gần và hồ sơ. Tra chính xác theo cặp `(project_id, mã căn)` khi có đủ thông tin, rồi dùng tìm kiếm lai hiện tại cho câu hỏi mô tả. Với câu “căn đó giá sao?”, ưu tiên căn được nhắc rõ gần nhất. Nếu vẫn còn hai căn có thể khớp, hỏi khách xác nhận mã căn.
- Giữ nguyên hàng và cột khi nhập bảng giá hoặc lịch thanh toán. Gắn đoạn dữ liệu với mã căn, loại giá, đơn vị và điều kiện. Khi khách yêu cầu so sánh, lấy nguồn cho từng dự án và từng căn rồi mới ghép vào prompt.
- Tạo vector truy vấn một lần cho mỗi câu hỏi và tái sử dụng khi tìm trong nhiều dự án dùng cùng model embedding. Luồng hiện tại gọi `retrieve()` theo từng dự án. Đo số lần gọi embedding và thời gian trước khi bổ sung bước xếp hạng bằng model. [Truy xuất dự án](multiz-source-0.3.4/multiz/src/database_du_an/mod.rs)

### 3. Quyết định trả lời, hỏi thêm hay chuyển cho người dùng

Mở rộng đầu ra có cấu trúc của `generate()` với hành động đề xuất, danh sách dữ kiện và mã nguồn cho từng dữ kiện. Giữ phần văn bản gửi khách trong `reply_messages`. Những câu xã giao và kiến thức chung có thể đi thẳng qua luồng trả lời hiện có. Với giá, diện tích, cọc và thanh toán, app kiểm tra mã nguồn có nằm trong tập đã truy xuất, đúng dự án, đúng căn, đúng đơn vị và còn hiệu lực.

| Trạng thái bằng chứng | Hành động |
| --- | --- |
| Nguồn rõ, còn hiệu lực, đúng dự án và mã căn | Trả lời trực tiếp, ưu tiên đúng ý khách hỏi. |
| Chưa rõ khách hỏi căn nào hoặc nói đến loại ngân sách nào | Hỏi một câu ngắn để xác nhận. |
| Giá hoặc chính sách thiếu nguồn, đã hết hiệu lực hoặc có hai bản cùng mâu thuẫn | Báo cần kiểm tra lại và chuyển người dùng ở các trường hợp cần xác nhận nghiệp vụ. |
| Khách yêu cầu giữ căn, xác nhận cọc hoặc thực hiện giao dịch | Bàn giao cho người dùng theo quy tắc giao dịch của ứng dụng. |

Màn hình bản nháp hiển thị tiêu đề, mục và phiên bản tài liệu để người dùng xem nhanh. Khi chạy tự động, chỉ gửi nội dung đã qua kiểm tra tương ứng với loại câu hỏi. Áp dụng quyết định này ở phần soạn chung cho Zalo Web và OA. Giữ bước xác minh hội thoại ngay trước khi gửi trên từng kênh. [Luồng dùng chung](multiz-source-0.3.4/multiz/src/bot.rs) · [Luồng OA](multiz-source-0.3.4/multiz/src/oa_bot.rs)

### 4. Học từ bản nháp người dùng đã sửa

1. Trong chế độ gợi ý, thêm lựa chọn **Dùng làm ví dụ** sau khi người dùng sửa hoặc duyệt. Ghi lại loại tình huống, câu khách đã ẩn thông tin nhận dạng, câu được duyệt và lý do sửa nếu có. Một tin nhắn được gửi vẫn cần thao tác duyệt riêng để vào kho mẫu.
2. Loại số điện thoại, tên riêng và dữ kiện biến động như mức giá khỏi ví dụ dùng chung. Thông tin của khách tiếp tục nằm trong hồ sơ hội thoại. Dữ kiện sản phẩm được cập nhật qua kho tài liệu dự án.
3. Chỉ lập chỉ mục cho ví dụ đã duyệt. Ưu tiên ví dụ cùng ý định và giai đoạn tư vấn. Tìm một vài mẫu gần nhất bằng kho `playbook` và đưa vào prompt như ví dụ về cách xử lý. Ví dụ dùng sai có thể tắt hoặc thay thế mà vẫn giữ lịch sử duyệt.

Với chiến dịch, áp dụng vòng phản hồi riêng cho lời mời kết bạn và tin mở đầu. Một mẫu lời chào được duyệt có thể giúp AI viết tự nhiên hơn. Việc lời mời có tới hay không vẫn được xác định ở bước gửi Zalo. [Kho kịch bản](multiz-source-0.3.4/multiz/src/playbook.rs) · [Soạn chiến dịch](multiz-source-0.3.4/multiz/src/campaign.rs) · [Gửi chiến dịch](multiz-source-0.3.4/multiz/src/campaign_bot.rs)

## Ví dụ về hành vi cần đạt

- **Khách hỏi tiếp về một căn.** Khi khách nhắn “Căn đó bao nhiêu?” ngay sau khi trao đổi về căn `A-1203`, app lấy đúng dự án và mã `A-1203` từ lịch sử. Nếu tìm thấy bảng giá còn hiệu lực, AI trả giá của căn đó. Nếu thiếu nguồn, AI báo cần kiểm tra lại.
- **Khách thay đổi tài chính.** Nếu khách nói “4 tỷ là tổng ngân sách, em đừng tính là vốn tự có”, app lưu `4 tỷ` dưới loại tổng ngân sách, đánh dấu dữ kiện cũ đã thay thế và sử dụng mức mới khi lọc căn.
- **Người dùng sửa câu trả lời.** Nếu người dùng sửa một bản nháp về việc khách muốn bàn thêm với gia đình và duyệt làm mẫu, lần sau AI có thể lấy lại cách hỏi đó cho một tình huống tương tự. Hồ sơ và nội dung riêng của khách đầu tiên vẫn thuộc hội thoại đó.

## Thứ tự triển khai và nghiệm thu

| Giai đoạn | Phần triển khai | Điều kiện kiểm tra |
| --- | --- | --- |
| 0 | Tạo bộ hội thoại chuẩn, chốt nguồn đúng và đo bản hiện tại | Phát lại cùng đầu vào và ghi kết quả, nguồn được lấy, số lần gọi model và độ trễ. |
| 1 | Thêm phiên bản tài liệu, định danh nguồn, tra mã căn và kiểm tra dữ kiện | Bộ kiểm thử không có trường hợp tự gửi nhầm dự án, mã căn hoặc chính sách hết hiệu lực. |
| 2 | Nâng cấp bộ nhớ khách và cách xử lý mâu thuẫn | Đọc được hồ sơ cũ. Kiểm thử xác nhận cập nhật đúng ngân sách, không lẫn tài khoản và không ghi trùng khi phát lại. |
| 2b | Thêm suy luận theo mạch chat, chọn cách đáp và kiểm tra bản nháp | Chấm mù bản cũ và mới trên cùng tình huống. Kiểm tra câu hỏi lặp, cách xử lý lời phản đối và các lời từ chối rõ ràng. |
| 3 | Duyệt bản nháp và đưa ví dụ vào kho kịch bản | Chỉ mẫu đã duyệt được truy xuất. So sánh mức đúng ý và tỷ lệ cần sửa với kết quả giai đoạn 0. |
| 4 | Thử trên một tài khoản ở chế độ gợi ý, sau đó mở tự động theo nhóm câu hỏi | Báo cáo chất lượng và tốc độ đạt ngưỡng đã chốt. Có thể tắt luồng nâng cấp theo tài khoản để quay về cách soạn cũ. |

### Cách đo trước và sau

Chuẩn bị khoảng 60–100 tình huống đã ẩn thông tin khách. Bao gồm câu hỏi ngắn theo mạch chat, trùng mã căn giữa dự án, chính sách hết hạn, hai tài liệu mâu thuẫn, ngân sách thay đổi, hỏi cọc, thiếu nguồn, khách muốn dừng tư vấn và ví dụ cần bàn giao. Tách bộ dùng để chỉnh prompt khỏi bộ nghiệm thu. Chạy phát lại ở chế độ tạo bản nháp; chấm theo nguồn và câu trả lời kỳ vọng.

| Chỉ số | Mốc đề xuất để bắt đầu |
| --- | --- |
| Sai giá, mã căn, dự án hoặc dữ kiện giao dịch trong lượt đủ điều kiện tự gửi | 0 lỗi trong bộ nghiệm thu. Một lỗi ở nhóm này giữ luồng đó ở chế độ gợi ý. |
| Tìm được nguồn đúng khi bộ test có nguồn chuẩn | Ít nhất 90% tình huống có nguồn đúng trong 5 đoạn đầu. |
| Chọn đúng hành động trả lời, hỏi lại hoặc bàn giao | Ít nhất 90% trên bộ nghiệm thu, đồng thời xem riêng tỷ lệ bàn giao thừa. |
| Trả lời khéo và đúng mạch | Chấm mù 0–2 điểm cho mỗi tiêu chí gồm đúng trọng tâm, dùng đúng ngữ cảnh, giọng tự nhiên và bước tiếp theo phù hợp. So sánh điểm từng tiêu chí trên cùng tình huống. |
| Hỏi lại thông tin đã biết hoặc tiếp tục nhắn khi khách yêu cầu dừng | Đo riêng tỷ lệ hỏi lặp. Yêu cầu 0 lần tự nhắn tiếp trong nhóm kiểm thử khách đã yêu cầu dừng. |
| Bản nháp cần người dùng sửa ý hoặc dữ kiện | Đo trên các lượt đã duyệt. Mục tiêu giảm so với bản hiện tại trên cùng nhóm câu hỏi. |
| Độ trễ khi model đã nạp | Đo P50 và P95, tách thời gian xếp hàng khỏi thời gian tra cứu và soạn. Mốc ban đầu cho P95 là tăng tối đa 20% so với đường cơ sở. |

Các mốc trên là đề xuất nghiệm thu, chưa phải số đo thực tế. Báo cáo kiểm thử chỉ cần mã tình huống, phiên bản model và prompt, mã nguồn đã truy xuất, lý do chọn hành động và thời gian xử lý. Phiên bản đầu có thể dùng kho JSON, chỉ mục vector và hàng đợi Ollama hiện có. Fine-tuning chỉ nên được đánh giá sau khi có đủ ví dụ đã duyệt và bộ kiểm thử cho thấy phần còn yếu chủ yếu là cách diễn đạt hoặc xử lý tình huống.
