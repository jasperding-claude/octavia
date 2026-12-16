//! 算子模板：每个样本原样放行。
//!
//! 写新算子时复制这个 crate，改 `describe` 和 `process`；有状态的算子还要实现
//! `configure`、`snapshot`、`restore`（接口见仓库根目录 `wit/processor.wit`）。

wit_bindgen::generate!({
    world: "processor",
    path: "../../wit",
});

struct Template;

impl Guest for Template {
    fn describe() -> String {
        serde_json::json!({
            "name": "template",
            "version": env!("CARGO_PKG_VERSION"),
            "paramsSchema": { "type": "object", "additionalProperties": false },
        })
        .to_string()
    }

    fn configure(_point: u32, params: String) -> Result<(), String> {
        let v: serde_json::Value =
            serde_json::from_str(&params).map_err(|e| format!("参数不是合法 JSON：{e}"))?;
        match v.as_object() {
            Some(o) if o.is_empty() => Ok(()),
            Some(_) => Err("模板算子不接受参数".into()),
            None => Err("参数必须是 JSON 对象".into()),
        }
    }

    fn process(batch: Vec<Sample>) -> Vec<Output> {
        batch
            .into_iter()
            .map(|s| Output {
                value: s.value,
                quality: s.quality,
                keep: true,
                flags: 0,
            })
            .collect()
    }

    fn snapshot() -> Vec<u8> {
        Vec::new()
    }

    fn restore(_state: Vec<u8>) -> Result<(), String> {
        Ok(())
    }
}

export!(Template);
