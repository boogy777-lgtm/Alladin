//! Настройки расчёта. Порядок узлов в файле не задаёт порядок их вызова.
use crate::frames::Frame;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub version: u64,
    pub nodes: Vec<Node>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Node {
    Bars {
        id: String,
        key: String,
        currency: String,
        frame: Frame,
    },
    Ema {
        id: String,
        input: String,
        currency: String,
        period: u32,
    },
    Difference {
        id: String,
        left: String,
        right: String,
        currency: String,
    },
}

impl Node {
    pub fn id(&self) -> &str {
        match self {
            Self::Bars { id, .. } | Self::Ema { id, .. } | Self::Difference { id, .. } => id,
        }
    }

    pub fn currency(&self) -> &str {
        match self {
            Self::Bars { currency, .. }
            | Self::Ema { currency, .. }
            | Self::Difference { currency, .. } => currency,
        }
    }
}

impl Plan {
    /// Проверяет связи до обращения к архиву. Каждый индекс следует за своими входами.
    pub fn order(&self) -> Result<Vec<usize>, String> {
        if self.version == 0 || self.version > i64::MAX as u64 || self.nodes.is_empty() {
            return Err("invalid plan version or empty plan".into());
        }
        let mut ids = HashMap::new();
        for (i, node) in self.nodes.iter().enumerate() {
            let id = node.id();
            if id.trim().is_empty() || ids.insert(id, i).is_some() {
                return Err(format!("empty or duplicate node id {id:?}"));
            }
            let currency = node.currency();
            if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
                return Err(format!("invalid currency at {id}"));
            }
        }

        let mut bars = HashSet::new();
        let mut emas = HashSet::new();
        let mut differences = HashSet::new();
        let mut consumers = vec![Vec::new(); self.nodes.len()];
        let mut pending = vec![0; self.nodes.len()];
        let mut order = Vec::with_capacity(self.nodes.len());
        for (i, node) in self.nodes.iter().enumerate() {
            let id = node.id();
            let inputs: &[&str] = match node {
                Node::Bars { key, frame, .. } => {
                    let grid = frame.canonical()?;
                    if key.trim().is_empty() || !bars.insert((key, grid)) {
                        return Err(format!("empty or duplicate series and frame at {id}"));
                    }
                    order.push(i);
                    continue;
                }
                Node::Ema { input, period, .. } => {
                    if *period == 0 || !emas.insert((input, period)) {
                        return Err(format!("zero period or duplicate EMA at {id}"));
                    }
                    &[input]
                }
                Node::Difference { left, right, .. } => {
                    if left == right || !differences.insert((left, right)) {
                        return Err(format!("duplicate input or difference at {id}"));
                    }
                    &[left, right]
                }
            };
            for &input in inputs {
                let &from = ids
                    .get(input)
                    .ok_or_else(|| format!("unknown input {input} at {id}"))?;
                let source = &self.nodes[from];
                let supplies_bars = matches!(source, Node::Bars { .. });
                if supplies_bars != matches!(node, Node::Ema { .. }) {
                    return Err(format!("wrong input type from {input} to {id}"));
                }
                if source.currency() != node.currency() {
                    return Err(format!("currency mismatch from {input} to {id}"));
                }
                consumers[from].push(i);
            }
            pending[i] = inputs.len();
        }
        for &i in &order {
            if consumers[i].is_empty() {
                return Err(format!("unused bars at {}", self.nodes[i].id()));
            }
        }

        // Очередь готовых узлов одновременно служит результатом обхода.
        let mut cursor = 0;
        while cursor < order.len() {
            for &i in &consumers[order[cursor]] {
                pending[i] -= 1;
                if pending[i] == 0 {
                    order.push(i);
                }
            }
            cursor += 1;
        }
        if order.len() != self.nodes.len() {
            return Err("cycle in plan".into());
        }
        Ok(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn config() -> Value {
        json!({"version":1,"nodes":[
            {"kind":"difference","id":"spread","currency":"RUB","left":"fast","right":"slow"},
            {"kind":"ema","id":"fast","currency":"RUB","input":"m5","period":9},
            {"kind":"ema","id":"slow","currency":"RUB","input":"m5","period":21},
            {"kind":"bars","id":"m5","currency":"RUB","key":"A","frame":Frame::Native}
        ]})
    }

    #[test]
    fn json_order_and_fan_out() {
        let plan: Plan = serde_json::from_str(&config().to_string()).unwrap();
        assert_eq!(plan.order().unwrap(), [3, 1, 2, 0]);
        assert_eq!(serde_json::to_value(plan).unwrap(), config());
        for field in ["extra", "left"] {
            let mut cfg = config();
            cfg["nodes"][1][field] = json!("slow");
            assert!(serde_json::from_value::<Plan>(cfg).is_err());
        }
    }

    #[test]
    fn equivalent_fixed_grids_cannot_create_two_states() {
        let bars = |id: &str, anchor| Node::Bars {
            id: id.into(),
            key: "A".into(),
            currency: "RUB".into(),
            frame: Frame::Fixed {
                seconds: 2700,
                anchor,
                partial: crate::frames::Partial::Keep,
            },
        };
        let mut plan = Plan {
            version: 1,
            nodes: vec![bars("one", -300), bars("two", 2400)],
        };
        assert!(plan.order().unwrap_err().contains("duplicate"));
        plan.nodes[1] = bars("two", 0);
        for input in ["one", "two"] {
            plan.nodes.push(Node::Ema {
                id: format!("ema-{input}"),
                input: input.into(),
                currency: "RUB".into(),
                period: 9,
            });
        }
        assert_eq!(plan.order().unwrap(), [0, 1, 2, 3]);
        plan.version = 0;
        assert!(plan.order().is_err());
    }

    #[test]
    fn unused_bars_rejected_alongside_a_valid_branch() {
        let mut plan: Plan = serde_json::from_value(config()).unwrap();
        plan.nodes.push(Node::Bars {
            id: "unused".into(),
            key: "B".into(),
            currency: "RUB".into(),
            frame: Frame::Native,
        });
        assert!(plan.order().unwrap_err().contains("unused bars"));
        plan.nodes.drain(..4);
        assert!(plan.order().unwrap_err().contains("unused bars"));
    }

    #[test]
    fn rejects_bad_ports_settings_and_aliases() {
        for (index, field, value, reason) in [
            (0, "left", json!("m5"), "type"),
            (1, "input", json!("slow"), "type"),
            (2, "input", json!("missing"), "unknown"),
            (0, "currency", json!("USD"), "mismatch"),
            (3, "currency", json!("USD"), "mismatch"),
            (1, "id", json!("slow"), "duplicate"),
            (0, "right", json!("fast"), "duplicate"),
            (2, "period", json!(9), "duplicate"),
            (1, "period", json!(0), "zero"),
            (3, "key", json!(" "), "empty"),
        ] {
            let mut cfg = config();
            cfg["nodes"][index][field] = value;
            let plan: Plan = serde_json::from_value(cfg).unwrap();
            assert!(plan.order().unwrap_err().contains(reason), "{plan:?}");
        }
        for index in [0, 3] {
            let mut cfg = config();
            let mut alias = cfg["nodes"][index].clone();
            alias["id"] = json!("alias");
            cfg["nodes"].as_array_mut().unwrap().push(alias);
            let plan: Plan = serde_json::from_value(cfg).unwrap();
            assert!(plan.order().unwrap_err().contains("duplicate"));
        }
    }

    #[test]
    fn cycle_rejected_even_with_ready_nodes() {
        let mut cfg = config();
        cfg["nodes"][0]["right"] = json!("back");
        cfg["nodes"].as_array_mut().unwrap().push(json!({
            "kind":"difference","id":"back","currency":"RUB","left":"spread","right":"slow"
        }));
        let plan: Plan = serde_json::from_value(cfg).unwrap();
        assert!(plan.order().unwrap_err().contains("cycle"));
    }
}
