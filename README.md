# VideoCompare

Rust + egui 视频 A/B 对比工具。支持实时播放、滑块对比、放大镜与小地图定位。

## 功能

- **格式**：ffmpeg 原生支持 mp4 / mkv / mov / avi / webm / ts / flv / wmv / mpg / m4v
- **对比模式**
  - 两个文件：A/B 各自独立视频
  - 同一文件双时间点：B 相对 A 偏移 N 秒
- **播放**：▶ 播放 / ⏸ 暂停 / ⏭ 逐帧，时间轴拖动 seek
- **A/B 滑块**：画面叠加，拖动中间分割线，左侧 A、右侧 B
- **放大镜**：nearest 像素级放大，倍数 2–16x
- **小地图**：缩略图点击/拖动选择放大区域

## 使用

1. 工具栏选模式（默认「两个文件」）
2. 点「选 A…」「选 B…」（同一文件模式只选 A，B 自动载入同一文件）
3. 点「▶ 播放」，或「⏭ 逐帧」
4. 拖画面对比；勾「放大镜」后在小地图选区域

## 构建

```bash
cargo build --release
# exe: target/release/videocompare.exe
```

依赖：ffmpeg + ffprobe 在同一目录（默认找 `E:/AI-models/ffmpeg-v1/ffmpeg-master-latest-win64-gpl-shared/bin/`，否则从 PATH 找）。

## 实现要点

- 解码：ffmpeg `-f rawvideo -pix_fmt rgb24` → 有界 channel → egui 纹理
- 节流：`try_send` 丢帧，播放端跟不上时不阻塞解码线程
- 停止：`stop()` 先 drain channel 再 join，避免死锁
- 纹理：`TextureOptions::NEAREST` 保像素细节
- 预览：长边缩放到 960px，避免 1080p 纹理上传压力

## 测试

```bash
cargo test
```

含 ffprobe 元数据探测与实帧解码测试（测试视频需存在，否则跳过）。
