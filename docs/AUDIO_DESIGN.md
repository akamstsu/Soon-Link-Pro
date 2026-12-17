# 音频实现约定

## 公共接口

- Windows Application Loopback：
  https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/
- AUDIOCLIENT_ACTIVATION_PARAMS：
  https://learn.microsoft.com/en-us/windows/win32/api/audioclientactivationparams/ns-audioclientactivationparams-audioclient_activation_params
- IAudioClient::Initialize：
  https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-initialize
- IAudioCaptureClient::GetBuffer：
  https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-getbuffer
- IAudioCaptureClient::ReleaseBuffer：
  https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-releasebuffer
- WAVEFORMATEX：
  https://learn.microsoft.com/en-us/windows/win32/api/mmeapi/ns-mmeapi-waveformatex
- Rust 原子内存顺序：
  https://doc.rust-lang.org/std/sync/atomic/enum.Ordering.html

接口声明使用 Rust Windows SDK 绑定。应用回录采用进程树包含模式、共享模式和事件回调；
先请求引擎采样率下的双声道 float32，失败后用新激活的客户端请求 signed PCM32。
PCM 字节率由采样率乘块对齐计算；激活 BLOB 大小由 SDK 类型的 `size_of` 得出。
异步完成回调持有参数内存；每个非空采集缓冲都由 RAII 归还，停止路径结束音频客户端。

物理流启动并收到当前版本的路由计划后，控制线程按计划中的 `Arc<AppInput>` 增删采集任务。
每个任务及其计划共享独立的双声道环形队列，按目标复用，删除和重排不将旧队列分配给其他程序。
主引擎不等待进程解析或异步激活。应用数据只在块首批量读取，积压时由消费端跳过过期样本。
同一槽在退出、失败重试和重连之间始终由同一线程写入，音频线程继续消费队列，采集侧不清空读游标。
采集等待同时监视进程退出和数据事件；停止时先唤醒所有采集线程，再等待其退出。
停止会提前结束应用线程对激活结果的等待，Windows 完成回调依旧持有激活参数直到回调释放。

## 应用参数

`bridge/src/config.rs` 定义共享协议布局和应用默认值。
默认 48 kHz、256 帧，虚拟方向为双声道。8192 帧音频队列及 4096 帧硬件队列是容量上限，
并不代表实际延迟；可用通道数还受设备、ASIO 和内存限制。
改变共享内存布局时必须同时升级 EXE、DLL 和映射协议标识。

## 音量

保存的推子位置在 0 至 1 之间。0 表示静音，其余位置对应 -40 至 0 dB。
幅度增益按 `exp(dB * ln(10) / 20)` 计算。输入、接线及输出增益在计划更新时合并，
音频回调只执行乘加；保持已有配置的音量刻度。

## 共享队列

每个队列仅允许一个生产者和一个消费者。样本写入后用 Release 发布写游标，
消费者用 Acquire 读取写游标；读游标对称发布。空间不足拒绝整块，避免半个块进入音频流。
游标采用环绕计数，容量为二的幂；不可信游标跨度不返回音频。
控制线程清空队列前须停止对应消费者，或保证由消费者执行。
回调路径不增加堆分配、等待锁、日志和文件访问。

## DAW 时钟和延迟

硬件映射 `SoonLinkProHardware_v3` 与虚拟映射 `PatchbayAsioBus{N}_v2`（MAGIC `0x50425432`）
按版本隔离，EXE 和 DLL 配套更新。两端按相同 `repr(C)` 布局和结构体大小映射，
页对齐基址满足原子字段的自然对齐；共享引用只在映射存活期间使用，工作线程持有自己的映射。
事件 `Local\SoonLinkProBlock_v3_{pid}` 两端各持有独立句柄，随所属对象释放。

DLL 启动时发布新的 `client_epoch`，引擎在块边界清空回程、写入起始帧并以 Release 确认。
引擎写完去程后发布累计帧数并通知事件；DLL 在宿主回调之间等待并以 Acquire 复查帧数，
事件合并不改变时钟，打不开事件时退回轮询。物理与虚拟回程全部写完才发布物理块写游标，
引擎以此判断是否可同步读取两路。宿主长时间卡顿、心跳过期后重新握手。

声卡块长 E、宿主块长 D 时，回程预缓冲目标为 `ceil((E + D - gcd(E,D)) / E)` 个声卡块，
稳定档再加一块，最多保留队列能容纳的完整块。等块长时极速档只等一块。
ASIO 延迟上报采用后端输入、输出值，输出另加回程目标；后端无报告时按块长估算。
Windows 虚拟音频独立校正时钟漂移，起始目标取一块与设置下限的较大值，欠载后逐步增加余量。
稳定播放每满十秒降低约 1 ms 额外余量，由速率校正消化差值。WASAPI 输入针对所有声道
使用同一小数游标，按实际输入输出块长与积压调整读取速率。上述目标均非实测往返延迟。

## 缓冲和资源生命周期

实体 ASIO 的回调表由控制线程保存在固定地址的 Box 中，直到对应的 `disposeBuffers` 完成。
创建前校验长度、声卡限制和步进；创建后检查每个声道的两侧指针。回调只访问本次申请的帧数，
按样本格式拷贝字节，不要求底层样本指针对齐到浮点类型。仅对成功启动的流调用 stop，
仅对已创建的缓冲调用 dispose，随后释放通道描述和 COM 对象。

DLL 两侧缓冲由驱动实例的 `Vec<f32>` 持有并按 f32 对齐；指针表在工作线程启动前构造，
每次只借用当前半边的宿主块长，调用宿主前结束写借用，回调返回后再次检查运行状态和代次。
工作线程退出后释放缓冲。位置和单调时间使用序列计数器成对发布。

USB/IP 每个导出设备只允许一个导入连接；连接线程在等时和中断线程退出后释放占用标志。
等时工作线程复用私有 PCM 暂存区。退出时仅清理由本次连接记录、仍处在导入状态的端口，
每批最多四个清理进程，共用四秒截止时间。该截止时间不含声卡驱动和其他工作线程退出。
