# VideoCompare

基于 Rust + egui/eframe 的视频 A/B 对比工具。单主时钟同步播放、滑块分割对比、像素级放大镜与小地图定位，中文界面。

## 功能

- **格式**：由 ffmpeg 决定，支持 mp4 / mkv / mov / avi / webm / ts / flv / wmv / mpg / m4v 等
- **对比模式**
  - 两个文件：A、B 各自独立视频
  - 同一文件双时间点：B 相对 A 偏移 N 秒（±10 秒可调）
- **同步播放**
  - 载入后保持暂停，必须手动点「▶ 播放」
  - A/B 共用单一主时钟，取「最接近主时钟」的帧，误差不超过半个帧间隔
  - B 落后超过 2 秒自动重新对齐；播到片尾自动暂停
  - 「⏭ 逐帧」两路同步前进；时间轴拖动两路同步 seek
- **A/B 滑块**：主画面与放大镜各有一条分割线，共用同一个位置，拖任一处两边同步
- **放大镜**：2–16 倍，`NEAREST` 采样保留像素细节；放大镜内可直接拖分割线对比 A/B
- **小地图**：点击/拖动选择要放大的区域
- **Windows**：GUI 与所有 ffmpeg/ffprobe 子进程均无控制台窗口

## 快速开始

1. 下载 `videocompare.exe`
2. 把 `ffmpeg.exe` 和 `ffprobe.exe` 放在 exe 同目录（或确保它们在 `PATH` 中）
3. 双击运行，点「选 A…」「选 B…」载入视频
4. 点「▶ 播放」开始同步播放；拖画面中间的分割线切换 A/B
5. 勾选「放大镜」，在左下小地图点选要放大的区域，再拖放大镜里的分割线做像素级对比

## 界面说明

| 区域 | 作用 |
|---|---|
| 顶部工具栏 | 模式切换、选文件、播放/暂停/逐帧、放大镜开关、倍数、主时钟显示 |
| 中央主画面 | A/B 叠加，左 A 右 B，拖动白色分割线调整对比位置 |
| 左下小地图 | 点击或拖动选择放大区域（红框） |
| 右下放大镜 | 同一选区的 A/B 叠加，自带分割滑块 |

## 构建

```bash
cargo build --release
# exe: target/release/videocompare.exe
```

发布构建已在 `Cargo.toml` 中配置：

```toml
[profile.release]
opt-level = 2
lto = "thin"
strip = true
panic = "abort"
```

本机 `cargo build --release` 可能在 winit 的 build script 处卡住，推荐用 CI 构建发布产物；debug 版可正常开发与测试。

## 关于二进制体积

开发过程中 `target/debug/videocompare.exe` 约 **131 MB**，看起来很大，原因有两个：

1. **调试符号占大头**：实测对 debug exe 执行 `strip` 后只剩 **26.5 MB**，也就是说约 **105 MB 是 DWARF 调试信息**，不参与程序运行，只用于调试器显示函数名和源码行号。
2. **依赖全静态链接**：`Cargo.lock` 里有 422 个包，egui/eframe、winit、glutin/glow、字体栈、rfd、serde 等全部静态链进单个 exe，不需要额外运行时。这部分构成 `strip` 后的约 26 MB。

发布版启用 `strip = true` + `lto = "thin"` + `panic = "abort"`，CI 实际产出的 `videocompare.exe` 只有约 **4.7 MB**（LTO 与 panic=abort 进一步剔除大量代码）。如果你下载到的 exe 有 100 MB 以上，那是 debug 构建，不是发布版。

## 实现要点

- **解码**：ffmpeg `-f rawvideo -pix_fmt rgb24` 输出原始帧 → 有界 channel（容量 3）→ egui 纹理
- **实时性**：播放时给 ffmpeg 加 `-re`，按原生帧率吐帧，避免 channel 里是「解码进度」而非「播放时间」
- **严格对齐**：`poll_at(target)` 从 channel 里选 pts 最接近主时钟的帧；主时钟按真实经过时间推进，不用某一路的帧时间回写
- **线程安全**：`try_send` 丢帧不阻塞；`stop()` 先 drain channel 再 join，避免停止死锁
- **画面几何**：两路视频画进同一个 letterbox 显示矩形，仅用 `clip_rect` 分割，比例正确且分割线严格对齐
- **字体**：注入 MiSans / 微软雅黑，避免 egui 默认字体把中文画成方块
- **子进程**：Windows 下统一 `CREATE_NO_WINDOW`，杜绝终端窗口闪烁

## 测试

```bash
cargo test
```

共 5 项测试：中文无关的几何测试（letterbox 比例、clip 对齐）、ffprobe 元数据探测、实帧解码、`poll_at` 选帧逻辑。依赖外部视频的测试在素材不存在时自动跳过。

## 许可

MIT
