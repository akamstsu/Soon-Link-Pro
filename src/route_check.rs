use crate::audio::{Node, Route};

pub fn routing_blocks(
    input: &Node,
    route: Route,
    output: &Node,
    all_muted: bool,
) -> Vec<&'static str> {
    let mut blocks = Vec::new();
    if !route.on {
        blocks.push("这两个声道没有接线");
    }
    if all_muted {
        blocks.push("工作台已启用「全部静音」");
    }
    for (muted, fader, muted_text, zero_text) in [
        (input.mute, input.fader, "输入声道已静音", "输入音量为零"),
        (route.mute, route.fader, "这条连接已静音", "连接音量为零"),
        (output.mute, output.fader, "输出声道已静音", "输出音量为零"),
    ] {
        if muted {
            blocks.push(muted_text);
        }
        if fader <= 0.0 {
            blocks.push(zero_text);
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Graph;

    #[test]
    fn reports_all_route_blocks_and_ignores_display_visibility() {
        let mut graph = Graph::new(0, 0);
        let input = &mut graph.inputs[0];
        let output = &mut graph.outputs[0];
        input.visible = false;
        let open = Route {
            on: true,
            ..Route::default()
        };
        assert!(routing_blocks(input, open, output, false).is_empty());
        input.fader = 0.0;
        output.mute = true;
        let blocked = Route {
            mute: true,
            ..Route::default()
        };
        assert_eq!(
            routing_blocks(input, blocked, output, true),
            [
                "这两个声道没有接线",
                "工作台已启用「全部静音」",
                "输入音量为零",
                "这条连接已静音",
                "输出声道已静音",
            ]
        );
    }
}
