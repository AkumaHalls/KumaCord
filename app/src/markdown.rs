//! Markdown miúdo do chat (v2.1): a citação `> ` e o spoiler `||...||` — as duas lacunas da
//! varredura de paridade do Discord. Regras puras de string, sem egui: quem pinta é o renderer
//! em `chat_extras.rs`.
//!
//! Só entra o que o composer do Discord produz:
//! - uma linha que começa com `"> "` é citação; um `">"` sozinho ou `">texto"` continuam texto;
//! - `||...||` esconde o que está dentro até o clique; um `||` sem par ou um `||||` vazio
//!   continuam texto; spoiler não aninha e fecha no próximo `||` da mesma linha.

/// Uma linha do corpo de uma mensagem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row<'a> {
    /// A linha começa com `"> "`: desenhar como citação.
    pub quote: bool,
    /// O texto da linha sem o prefixo `"> "` quando é citação; a linha inteira quando não é.
    pub text: &'a str,
}

/// Divide `content` em linhas, marcando as que começam com `"> "`.
pub fn rows(content: &str) -> Vec<Row<'_>> {
    content
        .split('\n')
        .map(|line| match line.strip_prefix("> ") {
            Some(text) => Row { quote: true, text },
            None => Row { quote: false, text: line },
        })
        .collect()
}

/// Um pedaço de uma linha: texto comum ou o conteúdo escondido de um `||spoiler||`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Span<'a> {
    Text(&'a str),
    Spoiler(&'a str),
}

/// Divide `line` em texto e spans de spoiler. O `||` de abertura e o de fechamento somem de um
/// `Spoiler`; abertura sem fechamento e `||||` vazio ficam no texto em volta.
pub fn spans(line: &str) -> Vec<Span<'_>> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut text_from = 0;
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] != b'|' || bytes[i + 1] != b'|' {
            i += 1;
            continue;
        }
        let body = i + 2;
        // Sem fechamento na linha, a abertura é texto comum (o scanner segue depois dela).
        let Some(close) = find_close(bytes, body) else {
            i += 2;
            continue;
        };
        // `||||`: spoiler vazio não é spoiler.
        if close == body {
            i += 2;
            continue;
        }
        if text_from < i {
            out.push(Span::Text(&line[text_from..i]));
        }
        out.push(Span::Spoiler(&line[body..close]));
        i = close + 2;
        text_from = i;
    }
    if text_from < line.len() {
        out.push(Span::Text(&line[text_from..]));
    }
    out
}

fn find_close(bytes: &[u8], from: usize) -> Option<usize> {
    let mut j = from;
    while j + 1 < bytes.len() {
        if bytes[j] == b'|' && bytes[j + 1] == b'|' {
            return Some(j);
        }
        j += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_needs_the_marker_and_the_space() {
        assert_eq!(
            rows("primeira\n> citada\n>outra\n>\n> \nsem"),
            vec![
                Row { quote: false, text: "primeira" },
                Row { quote: true, text: "citada" },
                Row { quote: false, text: ">outra" },
                Row { quote: false, text: ">" },
                Row { quote: true, text: "" },
                Row { quote: false, text: "sem" },
            ]
        );
    }

    #[test]
    fn spoilers_close_at_the_next_pair_and_bad_markers_stay_text() {
        assert_eq!(spans("oi ||segredo|| fim"), vec![Span::Text("oi "), Span::Spoiler("segredo"), Span::Text(" fim")]);
        assert_eq!(spans("||a|| ||b||"), vec![Span::Spoiler("a"), Span::Text(" "), Span::Spoiler("b")]);
        assert_eq!(spans("olá ||segredo 😀||!"), vec![Span::Text("olá "), Span::Spoiler("segredo 😀"), Span::Text("!")]);
        // Sem fechamento, vazio, e o par sozinho: tudo continua texto.
        assert_eq!(spans("||aberto"), vec![Span::Text("||aberto")]);
        assert_eq!(spans("||"), vec![Span::Text("||")]);
        assert_eq!(spans("||||"), vec![Span::Text("||||")]);
        // Não aninha: o primeiro fechamento encerra o primeiro spoiler; o `||` seguinte, sem par,
        // fica no texto.
        assert_eq!(spans("||a ||b|| c"), vec![Span::Spoiler("a "), Span::Text("b|| c")]);
    }
}
