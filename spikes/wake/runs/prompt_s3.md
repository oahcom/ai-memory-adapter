WI-1 wake proof（C 路投递实测）。你被唤醒为 implementer。

1. 读取文件：D:\code\_wt-wake\spikes\wake\runs\wake-20261130T201909-80638e\task.txt
2. 计算它的 SHA-256（小写十六进制）。
3. 打开这个 URL，并把哈希作为 sha256 参数拼上：

   http://127.0.0.1:8791/ack?job=wake-20261130T201909-80638e&nonce=18ac47f8dfdb24f4d99ffdb42387bb86&session=ses-wake-chatgpt-001&sha256=<你的哈希>

4. 回报你实际拿到的 HTTP 状态与哈希。

job_id: wake-20261130T201909-80638e
nonce:  18ac47f8dfdb24f4d99ffdb42387bb86
session: ses-wake-chatgpt-001

只需要一句结论 + 你实际做到哪一步。
