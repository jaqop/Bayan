//! The letters behind Arabic presentation forms.
//!
//! Vim (`arabicshape`, on by default) picks the joined shape of every Arabic letter itself and
//! prints the code point of that shape. On the screen of a terminal that joins letters this is the
//! same text spelled in characters that no search finds and that paste as something else.
//! Word signs, such as the one for "Allah", are characters of their own and stay.

/// First and last form, and the letter they are shapes of.
#[rustfmt::skip]
const FORMS: &[(char, char, char)] = &[
    ('\u{fb50}', '\u{fb51}', '\u{671}'),
    ('\u{fb52}', '\u{fb55}', '\u{67b}'),
    ('\u{fb56}', '\u{fb59}', '\u{67e}'),
    ('\u{fb5a}', '\u{fb5d}', '\u{680}'),
    ('\u{fb5e}', '\u{fb61}', '\u{67a}'),
    ('\u{fb62}', '\u{fb65}', '\u{67f}'),
    ('\u{fb66}', '\u{fb69}', '\u{679}'),
    ('\u{fb6a}', '\u{fb6d}', '\u{6a4}'),
    ('\u{fb6e}', '\u{fb71}', '\u{6a6}'),
    ('\u{fb72}', '\u{fb75}', '\u{684}'),
    ('\u{fb76}', '\u{fb79}', '\u{683}'),
    ('\u{fb7a}', '\u{fb7d}', '\u{686}'),
    ('\u{fb7e}', '\u{fb81}', '\u{687}'),
    ('\u{fb82}', '\u{fb83}', '\u{68d}'),
    ('\u{fb84}', '\u{fb85}', '\u{68c}'),
    ('\u{fb86}', '\u{fb87}', '\u{68e}'),
    ('\u{fb88}', '\u{fb89}', '\u{688}'),
    ('\u{fb8a}', '\u{fb8b}', '\u{698}'),
    ('\u{fb8c}', '\u{fb8d}', '\u{691}'),
    ('\u{fb8e}', '\u{fb91}', '\u{6a9}'),
    ('\u{fb92}', '\u{fb95}', '\u{6af}'),
    ('\u{fb96}', '\u{fb99}', '\u{6b3}'),
    ('\u{fb9a}', '\u{fb9d}', '\u{6b1}'),
    ('\u{fb9e}', '\u{fb9f}', '\u{6ba}'),
    ('\u{fba0}', '\u{fba3}', '\u{6bb}'),
    ('\u{fba4}', '\u{fba5}', '\u{6c0}'),
    ('\u{fba6}', '\u{fba9}', '\u{6c1}'),
    ('\u{fbaa}', '\u{fbad}', '\u{6be}'),
    ('\u{fbae}', '\u{fbaf}', '\u{6d2}'),
    ('\u{fbb0}', '\u{fbb1}', '\u{6d3}'),
    ('\u{fbd3}', '\u{fbd6}', '\u{6ad}'),
    ('\u{fbd7}', '\u{fbd8}', '\u{6c7}'),
    ('\u{fbd9}', '\u{fbda}', '\u{6c6}'),
    ('\u{fbdb}', '\u{fbdc}', '\u{6c8}'),
    ('\u{fbde}', '\u{fbdf}', '\u{6cb}'),
    ('\u{fbe0}', '\u{fbe1}', '\u{6c5}'),
    ('\u{fbe2}', '\u{fbe3}', '\u{6c9}'),
    ('\u{fbe4}', '\u{fbe7}', '\u{6d0}'),
    ('\u{fbe8}', '\u{fbe9}', '\u{649}'),
    ('\u{fbfc}', '\u{fbff}', '\u{6cc}'),
    ('\u{fe80}', '\u{fe80}', '\u{621}'),
    ('\u{fe81}', '\u{fe82}', '\u{622}'),
    ('\u{fe83}', '\u{fe84}', '\u{623}'),
    ('\u{fe85}', '\u{fe86}', '\u{624}'),
    ('\u{fe87}', '\u{fe88}', '\u{625}'),
    ('\u{fe89}', '\u{fe8c}', '\u{626}'),
    ('\u{fe8d}', '\u{fe8e}', '\u{627}'),
    ('\u{fe8f}', '\u{fe92}', '\u{628}'),
    ('\u{fe93}', '\u{fe94}', '\u{629}'),
    ('\u{fe95}', '\u{fe98}', '\u{62a}'),
    ('\u{fe99}', '\u{fe9c}', '\u{62b}'),
    ('\u{fe9d}', '\u{fea0}', '\u{62c}'),
    ('\u{fea1}', '\u{fea4}', '\u{62d}'),
    ('\u{fea5}', '\u{fea8}', '\u{62e}'),
    ('\u{fea9}', '\u{feaa}', '\u{62f}'),
    ('\u{feab}', '\u{feac}', '\u{630}'),
    ('\u{fead}', '\u{feae}', '\u{631}'),
    ('\u{feaf}', '\u{feb0}', '\u{632}'),
    ('\u{feb1}', '\u{feb4}', '\u{633}'),
    ('\u{feb5}', '\u{feb8}', '\u{634}'),
    ('\u{feb9}', '\u{febc}', '\u{635}'),
    ('\u{febd}', '\u{fec0}', '\u{636}'),
    ('\u{fec1}', '\u{fec4}', '\u{637}'),
    ('\u{fec5}', '\u{fec8}', '\u{638}'),
    ('\u{fec9}', '\u{fecc}', '\u{639}'),
    ('\u{fecd}', '\u{fed0}', '\u{63a}'),
    ('\u{fed1}', '\u{fed4}', '\u{641}'),
    ('\u{fed5}', '\u{fed8}', '\u{642}'),
    ('\u{fed9}', '\u{fedc}', '\u{643}'),
    ('\u{fedd}', '\u{fee0}', '\u{644}'),
    ('\u{fee1}', '\u{fee4}', '\u{645}'),
    ('\u{fee5}', '\u{fee8}', '\u{646}'),
    ('\u{fee9}', '\u{feec}', '\u{647}'),
    ('\u{feed}', '\u{feee}', '\u{648}'),
    ('\u{feef}', '\u{fef0}', '\u{649}'),
    ('\u{fef1}', '\u{fef4}', '\u{64a}'),
];

/// The letter `c` is a shape of, and the alef when it is a lam joined to one.
#[inline]
pub(super) fn letter(c: char) -> Option<(char, Option<char>)> {
    if !('\u{fb50}'..='\u{fefc}').contains(&c) {
        return None;
    }
    match c {
        '\u{fef5}'..='\u{fef6}' => return Some(('\u{644}', Some('\u{622}'))),
        '\u{fef7}'..='\u{fef8}' => return Some(('\u{644}', Some('\u{623}'))),
        '\u{fef9}'..='\u{fefa}' => return Some(('\u{644}', Some('\u{625}'))),
        '\u{fefb}'..='\u{fefc}' => return Some(('\u{644}', Some('\u{627}'))),
        _ => {},
    }
    let at = FORMS.partition_point(|&(_, last, _)| last < c);
    FORMS.get(at).filter(|&&(first, ..)| first <= c).map(|&(.., letter)| (letter, None))
}
