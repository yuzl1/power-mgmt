-- 节点自身上报的可用于继电器通道的 GPIO 能力列表（GPIO 编号、是否可用、是否保留、说明）。
-- 由固件 >= 2.1.0 在 /status 与心跳中上报，控制端创建设备时用来选择 GPIO。
ALTER TABLE nodes ADD COLUMN gpios_json TEXT NOT NULL DEFAULT '[]'
  CHECK (json_valid(gpios_json) AND json_type(gpios_json) = 'array');
