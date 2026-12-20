//! Bytes 字节序列原语（RFC-0017，2026-12-19）
//!
//! 为 CRC32 / 变长整数 / 位域提供最小可用的字节载体与算法原语；
//! interp/vm 共享本模块实现，保证双后端文案与结果逐字一致。
//! 语义约定：
//! - 元素为 0..=255 的 u8；越界/类型不符 → Err（调用侧转 Panic）
//! - 位序：LSB-first（bit 0 = byte 0 的最低位），跨字节小端连续编号
//! - CRC-32：IEEE 802.3（多项式 0xEDB88320，初值/异或 0xFFFFFFFF）
//! - varint：无符号 LEB128（7 bit/字节，最高位续位）；负数拒绝

/// List[Int] → Bytes（元素须 0..=255）
pub fn make_bytes(v: &crate::Value) -> Result<Vec<u8>, String> {
    let crate::Value::List(items) = v else {
        return Err(format!(
            "Bytes 构造参数应为 List[Int]，得到 {}",
            crate::display(v)
        ));
    };
    let mut out = Vec::new();
    for item in items.borrow().iter() {
        let crate::Value::Int(n) = item else {
            return Err(format!(
                "Bytes 仅支持 Int 元素，得到 {}",
                crate::display(item)
            ));
        };
        if *n < 0 || *n > 255 {
            return Err(format!("Bytes 元素须在 0..=255，得到 {n}"));
        }
        out.push(*n as u8);
    }
    Ok(out)
}

/// 切片 [start, end)：越界/负数/逆序 → Err
pub fn bytes_slice(data: &[u8], start: i64, end: i64) -> Result<Vec<u8>, String> {
    if start < 0 || end < start || end as usize > data.len() {
        return Err(format!(
            "Bytes.slice 范围非法：[{start}, {end})（长度 {}）",
            data.len()
        ));
    }
    Ok(data[start as usize..end as usize].to_vec())
}

/// IEEE CRC-32（u32）
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// 无符号 LEB128 编码（n >= 0）
pub fn varint_encode(n: i64) -> Result<Vec<u8>, String> {
    if n < 0 {
        return Err(format!("bytes.varint_encode 参数应为非负 Int，得到 {n}"));
    }
    let mut v = n as u64;
    let mut out = Vec::new();
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
    Ok(out)
}

/// 无符号 LEB128 解码：返回 (值, 新偏移)
pub fn varint_decode(data: &[u8], offset: i64) -> Result<(i64, usize), String> {
    if offset < 0 || offset as usize >= data.len() {
        return Err(format!(
            "bytes.varint_decode 偏移越界：{offset}（长度 {}）",
            data.len()
        ));
    }
    let mut i = offset as usize;
    let mut value: u64 = 0;
    let mut shift: u32 = 0;
    loop {
        if i >= data.len() {
            return Err(format!("bytes.varint_decode 数据截断（偏移 {i}）"));
        }
        let b = data[i];
        i += 1;
        if shift >= 64 || (shift == 63 && (b & 0x7F) > 1) {
            return Err("bytes.varint_decode 变长整数溢出".into());
        }
        value |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok((value as i64, i));
        }
        shift += 7;
    }
}

fn check_bits(data: &[u8], bit_offset: i64, width: i64) -> Result<(), String> {
    if bit_offset < 0 || width < 0 || width > 63 {
        return Err(format!(
            "字节位域参数非法：bit_offset={bit_offset}, width={width}（要求 >=0 且 width<=63）"
        ));
    }
    let end = bit_offset as u128 + width as u128;
    if end > data.len() as u128 * 8 {
        return Err(format!(
            "字节位域越界：bit_offset={bit_offset}, width={width}（总位数 {}）",
            data.len() * 8
        ));
    }
    Ok(())
}

/// 读取位域（LSB-first 小端位序）
pub fn get_bits(data: &[u8], bit_offset: i64, width: i64) -> Result<i64, String> {
    check_bits(data, bit_offset, width)?;
    let mut out: u64 = 0;
    for k in 0..width {
        let bit_index = (bit_offset + k) as usize;
        let byte = data[bit_index / 8];
        let bit = (byte >> (bit_index % 8)) & 1;
        out |= (bit as u64) << k;
    }
    Ok(out as i64)
}

/// 就地写入位域（只修改 width 位；value 取低 width 位）
pub fn set_bits(data: &mut [u8], bit_offset: i64, width: i64, value: i64) -> Result<(), String> {
    check_bits(data, bit_offset, width)?;
    let v = value as u64;
    for k in 0..width {
        let bit_index = (bit_offset + k) as usize;
        let mask = 1u8 << (bit_index % 8);
        if (v >> k) & 1 != 0 {
            data[bit_index / 8] |= mask;
        } else {
            data[bit_index / 8] &= !mask;
        }
    }
    Ok(())
}
