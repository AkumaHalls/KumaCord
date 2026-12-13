//! Names that never get in: slurs and heavy profanity, seen through the ways people write them.
//!
//! The check is deliberately not a spellchecker: it folds accents and look-alike letters, undoes
//! the usual leetspeak (`cuz4o`, `c0rn0`), treats punctuation as a separator (`c.u.z.a.o`,
//! `@cuzao`) and squeezes runs of the same letter (`cuuuzao`). The list is short and boring on
//! purpose — a hub that refuses every nickname is worse than one that misses an odd spelling.

/// Words that are refused wherever they appear inside a name.
///
/// Every entry is lowercase ASCII and at least four characters long: short words are handled by
/// [`TOKENS`], where a whole-word match cannot hit an innocent name (`Computador` has no `puta`
/// token, `Paulo` is not `pau`).
const SUBSTRINGS: &[&str] = &[
    // pt-BR
    "cuzao",
    "cusao",
    "cuzinho",
    "cuzudo",
    "cuzona",
    "arromb",
    "viado",
    "viadao",
    "viadinho",
    "veado",
    "boiola",
    "bichinha",
    "traveco",
    "caralho",
    "caralh",
    "porra",
    "merda",
    "bosta",
    "piranha",
    "piranh",
    "vagabund",
    "putaria",
    "putona",
    "punhet",
    "boquete",
    "xoxota",
    "buceta",
    "boceta",
    "piroca",
    "estupr",
    "pedofil",
    "crioulo",
    "escroto",
    "babaca",
    "otario",
    "otaria",
    "idiota",
    "imbecil",
    "cornuda",
    "corno",
    "retard",
    "nazist",
    "hitler",
    "mongoloid",
    // en
    "nigg",
    "faggot",
    "tranny",
    "chink",
    "kike",
    "porn",
];

/// Words refused only as a token of their own: they are too short (or too common inside other
/// words) to hunt for anywhere.
const TOKENS: &[&str] = &[
    "cu", "pau", "puta", "puto", "rola", "pinto", "corno", "bicha", "veado", "nazi", "mongol",
    "fag", "coon", "spic",
];

/// The name as the check reads it: accents folded, leetspeak decoded (`0`→`o`, `4`→`a`, `3`→`e`,
/// `@`→`a`), and everything that is not a letter or a digit turned into a separator.
fn fold(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ª' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'ď' | 'đ' => 'd',
            'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' => 'e',
            'ğ' => 'g',
            'í' | 'ì' | 'î' | 'ï' | 'ī' | 'į' => 'i',
            'ł' => 'l',
            'ñ' | 'ń' => 'n',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' | 'º' => 'o',
            'ř' => 'r',
            'ś' | 'š' => 's',
            'ť' => 't',
            'ú' | 'ù' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => 'u',
            'ý' | 'ÿ' => 'y',
            'ź' | 'ż' => 'z',
            '0' => 'o',
            '1' | '!' | '|' => 'i',
            '3' => 'e',
            '4' | '@' => 'a',
            '5' | '$' => 's',
            '7' => 't',
            '8' => 'b',
            '9' => 'g',
            other => other,
        };
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push(' ');
        }
    }
    out
}

/// The same but with every digit read as filler, so `cu123` is still `cu` (the leet pass reads
/// `123` as letters and would see `cuie`).
fn fold_filler(raw: &str) -> String {
    let letters: String = raw
        .chars()
        .map(|c| if c.is_ascii_digit() { ' ' } else { c })
        .collect();
    fold(&letters)
}

/// `cuuuzao` reads as `cuzao`: every run of the same letter becomes one.
fn squeeze(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last = '\0';
    for c in s.chars() {
        if c == last && c != ' ' {
            continue;
        }
        out.push(c);
        last = c;
    }
    out
}

fn match_in(text: &str) -> Option<&'static str> {
    if let Some(w) = SUBSTRINGS.iter().find(|w| text.contains(**w)) {
        return Some(w);
    }
    // `c u z a o` and `@ c u z a o`: the separators vanish.
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(w) = SUBSTRINGS.iter().find(|w| compact.contains(**w)) {
        return Some(w);
    }
    text.split_whitespace()
        .find_map(|t| TOKENS.iter().copied().find(|w| *w == t))
}

/// The slur the name carries, if any (for the server log; never echoed back to the person).
pub fn blocked_word(raw: &str) -> Option<&'static str> {
    let folded = fold(raw);
    for text in [&folded, &squeeze(&folded)] {
        if let Some(w) = match_in(text) {
            return Some(w);
        }
    }
    let filler = fold_filler(raw);
    for text in [&filler, &squeeze(&filler)] {
        if let Some(w) = match_in(text) {
            return Some(w);
        }
    }
    None
}

/// Would this name be refused on creation?
pub fn offensive_name(raw: &str) -> bool {
    blocked_word(raw).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_obvious_ones_are_refused() {
        for name in [
            "cuzao",
            "Cuzão",
            "@cuzao",
            "c u z a o",
            "c.u.z.a.o",
            "cuuuzao",
            "cuz4o",
            "CUZÃO",
            "cuzaozinho",
            "viado",
            "ViAdInHo",
            "arrombado",
            "boiola",
            "bicha",
            "traveco",
            "caralho",
            "porra",
            "merda",
            "bosta",
            "piranha",
            "vagabunda",
            "putaria",
            "punheta",
            "boquete",
            "xoxota",
            "buceta",
            "piroca",
            "estupro",
            "pedofilo",
            "nazista",
            "hitler",
            "nigger",
            "faggot",
            "retardado",
            "pornstar",
            "otário",
            "idiota",
        ] {
            assert!(offensive_name(name), "{name} slipped through");
        }
    }

    #[test]
    fn ordinary_names_pass() {
        for name in [
            "Curitiba",
            "Marcus",
            "Computador",
            "Paulo",
            "Paul",
            "Ubuntu",
            "Pastel",
            "Rolando",
            "Cauã",
            "Cuba",
            "Nazir",
            "Mongólia",
            "Spica",
            "Fagundes",
            "Coonan",
            "Cornélio",
            "Ana",
            "Tati",
            "dono",
            "Kuma",
            "Akuma",
            "Bia",
            "Lucas",
            "Matheus",
            "João",
            "Fábio",
            "César",
            "curiosidade",
            "assinatura",
        ] {
            assert!(!offensive_name(name), "{name} was refused");
        }
    }

    #[test]
    fn leet_and_separators_do_not_hide_a_slur() {
        assert!(offensive_name("c-u-z-4-o"));
        assert!(offensive_name("C U Z A O"));
        assert!(offensive_name("cuz@o"));
        assert!(offensive_name("cu123"));
        assert!(offensive_name("c0rn0"), "c0rn0");
    }

    #[test]
    fn short_words_only_match_whole() {
        assert!(!offensive_name("Marcus")); // "cu" inside a normal word
        assert!(!offensive_name("Paulo")); // "pau" inside a normal word
        assert!(offensive_name("Pau"));
        assert!(offensive_name("Cu"));
        assert!(offensive_name("Puta"));
    }
}
