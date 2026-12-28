//! Pure-Rust offline Hanzi-to-Pinyin converter with longest-prefix polyphone phrase matching
//! and optional clause-splitting markers for CollieCut dual-line styled subtitles.

use std::collections::HashMap;

use pinyin::ToPinyin;
use serde::{Deserialize, Serialize};

/// Output casing / diacritic style for generated pinyin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinyinCase {
    /// Uppercase ASCII separated by spaces, e.g. `"DUO HE NIU NAI"` (ideal for 1964 poster style).
    #[default]
    Upper,
    /// Lowercase ASCII separated by spaces, e.g. `"duo he niu nai"`.
    Lower,
    /// Lowercase with Unicode tone diacritics, e.g. `"duō hē niú nǎi"`.
    ToneMark,
}

impl PinyinCase {
    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "upper" | "upper_space" | "uppercase" => Some(Self::Upper),
            "lower" | "lower_space" | "lowercase" => Some(Self::Lower),
            "tone" | "tone_mark" | "tonemark" | "marks" => Some(Self::ToneMark),
            _ => None,
        }
    }
}

/// Configuration for [`hanzi_to_pinyin`].
#[derive(Debug, Clone, Default)]
pub struct PinyinOptions {
    pub case: PinyinCase,
    /// When `true`, splits clauses on `|`, `，`, `,`, `、`, `；`, `;` and joins column pinyin with `|`.
    pub split_by_clause: bool,
    /// Optional user/project phrase overrides (longest match wins over built-in dictionary).
    /// Values may be written in plain ASCII (e.g. `"ZHANG LAO"` or `"zhang lao"`) or with tone marks.
    pub overrides: HashMap<String, String>,
}

/// Built-in high-frequency lyric / spoken Mandarin polyphone phrases (plain ASCII lowercase;
/// also provides tone-marked versions when `PinyinCase::ToneMark` is requested).
const BUILTIN_POLYPHONES: &[(&str, &str, &str)] = &[
    // 4-char idioms & lyric phrases
    ("细嚼慢咽", "xi jiao man yan", "xì jiáo màn yàn"),
    ("兴风作浪", "xing feng zuo lang", "xīng fēng zuò làng"),
    ("虾兵蟹将", "xia bing xie jiang", "xiā bīng xiè jiàng"),
    ("心宽体胖", "xin kuan ti pang", "xīn kuān tǐ pàng"),
    ("一模一样", "yi mu yi yang", "yī mú yī yàng"),
    ("模棱两可", "mo leng liang ke", "mó léng liǎng kě"),
    ("不省人事", "bu xing ren shi", "bù xǐng rén shì"),
    ("长生不老", "chang sheng bu lao", "cháng shēng bù lǎo"),
    ("乐不可支", "le bu ke zhi", "lè bù kě zhī"),
    ("情不自禁", "qing bu zi jin", "qíng bù zì jīn"),
    ("不可估量", "bu ke gu liang", "bù kě gū liáng"),
    ("丢三落四", "diu san la si", "diū sān là sì"),
    ("大大落落", "da da luo luo", "dà dà luō luō"),
    ("参差不齐", "cen ci bu qi", "cēn cī bù qí"),
    ("重见天日", "chong jian tian ri", "chóng jiàn tiān rì"),
    ("卷土重来", "juan tu chong lai", "juǎn tǔ chóng lái"),
    ("朝三暮四", "zhao san mu si", "zhāo sān mù sì"),
    ("得过且过", "de guo qie guo", "dé guò qiě guò"),
    ("如鱼得水", "ru yu de shui", "rú yú dé shuǐ"),
    ("天旋地转", "tian xuan di zhuan", "tiān xuán dì zhuàn"),
    // 3-char phrases
    ("还不够", "hai bu gou", "hái bù gòu"),
    ("还没有", "hai mei you", "hái méi yǒu"),
    ("唐长老", "tang zhang lao", "táng zhǎng lǎo"),
    ("大人家", "da ren jia", "dà rén jiā"),
    ("怎么样", "zen me yang", "zěn me yàng"),
    ("没什么", "mei shen me", "méi shén me"),
    ("为什么", "wei shen me", "wèi shén me"),
    ("忍不住", "ren bu zhu", "rěn bù zhù"),
    ("睡不着", "shui bu zhao", "shuì bù zháo"),
    ("找不着", "zhao bu zhao", "zhǎo bù zháo"),
    ("看不着", "kan bu zhao", "kàn bù zháo"),
    ("听不着", "ting bu zhao", "tīng bù zháo"),
    ("用不着", "yong bu zhao", "yòng bù zháo"),
    ("了不起", "liao bu qi", "liǎo bù qǐ"),
    ("受不了", "shou bu liao", "shòu bù liǎo"),
    ("忘不了", "wang bu liao", "wàng bù liǎo"),
    ("跑不了", "pao bu liao", "pǎo bù liǎo"),
    ("少不了", "shao bu liao", "shǎo bù liǎo"),
    ("免不了", "mian bu liao", "miǎn bù liǎo"),
    ("差不多", "cha bu duo", "chà bù duō"),
    ("好不好", "hao bu hao", "hǎo bù hǎo"),
    ("行不行", "xing bu xing", "xíng bù xíng"),
    // 2-char high-frequency polyphone words
    ("长老", "zhang lao", "zhǎng lǎo"),
    ("长大", "zhang da", "zhǎng dà"),
    ("成长", "cheng zhang", "chéng zhǎng"),
    ("生长", "sheng zhang", "shēng zhǎng"),
    ("家长", "jia zhang", "jiā zhǎng"),
    ("班长", "ban zhang", "bān zhǎng"),
    ("队长", "dui zhang", "duì zhǎng"),
    ("校长", "xiao zhang", "xiào zhǎng"),
    ("院长", "yuan zhang", "yuàn zhǎng"),
    ("市长", "shi zhang", "shì zhǎng"),
    ("厂长", "chang zhang", "chǎng zhǎng"),
    ("师长", "shi zhang", "shī zhǎng"),
    ("长辈", "zhang bei", "zhǎng bèi"),
    ("长子", "zhang zi", "zhǎng zǐ"),
    ("长相", "zhang xiang", "zhǎng xiàng"),
    ("长胖", "zhang pang", "zhǎng pàng"),
    ("明了", "ming liao", "míng liǎo"),
    ("了解", "liao jie", "liǎo jiě"),
    ("了结", "liao jie", "liǎo jié"),
    ("了断", "liao duan", "liǎo duàn"),
    ("了然", "liao ran", "liǎo rán"),
    ("睡觉", "shui jiao", "shuì jiào"),
    ("午觉", "wu jiao", "wǔ jiào"),
    ("懒觉", "lan jiao", "lǎn jiào"),
    ("大觉", "da jiao", "dà jiào"),
    ("觉得", "jue de", "jué de"),
    ("感觉", "gan jue", "gǎn jué"),
    ("发觉", "fa jue", "fā jué"),
    ("察觉", "cha jue", "chá jué"),
    ("知觉", "zhi jue", "zhī jué"),
    ("还是", "hai shi", "hái shì"),
    ("还有", "hai you", "hái yǒu"),
    ("还没", "hai mei", "hái méi"),
    ("还要", "hai yao", "hái yào"),
    ("还在", "hai zai", "hái zài"),
    ("还能", "hai neng", "hái néng"),
    ("还会", "hai hui", "hái huì"),
    ("还好", "hai hao", "hái hǎo"),
    ("还想", "hai xiang", "hái xiǎng"),
    ("还说", "hai shuo", "hái shuō"),
    ("还行", "hai xing", "hái xíng"),
    ("还算", "hai suan", "hái suàn"),
    ("还债", "huan zhai", "huán zhài"),
    ("还钱", "huan qian", "huán qián"),
    ("归还", "gui huan", "guī huán"),
    ("偿还", "chang huan", "cháng huán"),
    ("模样", "mu yang", "mú yàng"),
    ("模具", "mu ju", "mú jù"),
    ("模子", "mu zi", "mú zi"),
    ("咱俩", "zan lia", "zán liǎ"),
    ("咱们", "zan men", "zán men"),
    ("哥俩", "ge lia", "gē liǎ"),
    ("姐俩", "jie lia", "jiě liǎ"),
    ("爷俩", "ye lia", "yé liǎ"),
    ("娘俩", "niang lia", "niáng liǎ"),
    ("父子俩", "fu zi lia", "fù zǐ liǎ"),
    ("音乐", "yin yue", "yīn yuè"),
    ("乐队", "yue dui", "yuè duì"),
    ("乐器", "yue qi", "yuè qì"),
    ("乐曲", "yue qu", "yuè qǔ"),
    ("乐谱", "yue pu", "yuè pǔ"),
    ("交响乐", "jiao xiang yue", "jiāo xiǎng yuè"),
    ("快乐", "kuai le", "kuài lè"),
    ("欢乐", "huan le", "huān lè"),
    ("娱乐", "yu le", "yú lè"),
    ("乐观", "le guan", "lè guān"),
    ("行家", "hang jia", "háng jiā"),
    ("行业", "hang ye", "háng yè"),
    ("银行", "yin hang", "yín háng"),
    ("排行", "pai hang", "pái háng"),
    ("同行", "tong hang", "tóng háng"),
    ("走路", "zou lu", "zǒu lù"),
    ("行为", "xing wei", "xíng wéi"),
    ("行动", "xing dong", "xíng dòng"),
    ("旅行", "lv xing", "lǚ xíng"),
    ("前行", "qian xing", "qián xíng"),
    ("滑行", "hua xing", "huá xíng"),
    ("重新", "chong xin", "chóng xīn"),
    ("重复", "chong fu", "chóng fù"),
    ("重逢", "chong feng", "chóng féng"),
    ("重来", "chong lai", "chóng lái"),
    ("重要", "zhong yao", "zhòng yào"),
    ("体重", "ti zhong", "tǐ zhòng"),
    ("沉重", "chen zhong", "chén zhòng"),
    ("重力", "zhong li", "zhòng lì"),
    ("着迷", "zhao mi", "zháo mí"),
    ("着急", "zhao ji", "zháo jí"),
    ("着火", "zhao huo", "zháo huǒ"),
    ("着凉", "zhao liang", "zháo liáng"),
    ("睡着", "shui zhao", "shuì zháo"),
    ("看着", "kan zhe", "kàn zhe"),
    ("笑着", "xiao zhe", "xiào zhe"),
    ("听着", "ting zhe", "tīng zhe"),
    ("走着", "zou zhe", "zǒu zhe"),
    ("活着", "huo zhe", "huó zhe"),
    ("等着", "deng zhe", "děng zhe"),
    ("跟着", "gen zhe", "gēn zhe"),
    ("穿着", "chuan zhe", "chuān zhe"),
    ("拿着", "na zhe", "ná zhe"),
    ("抱着", "bao zhe", "bào zhe"),
    ("躺着", "tang zhe", "tǎng zhe"),
    ("坐着", "zuo zhe", "zuò zhe"),
    ("站着", "zhan zhe", "zhàn zhe"),
    ("转动", "zhuan dong", "zhuàn dòng"),
    ("旋转", "xuan zhuan", "xuán zhuǎn"),
    ("转身", "zhuan shen", "zhuǎn shēn"),
    ("转弯", "zhuan wan", "zhuǎn wān"),
    ("转眼", "zhuan yan", "zhuǎn yǎn"),
    ("打转", "da zhuan", "dǎ zhuàn"),
    ("连转", "lian zhuan", "lián zhuàn"),
    ("干活", "gan huo", "gàn huó"),
    ("干嘛", "gan ma", "gàn má"),
    ("干脆", "gan cui", "gān cuì"),
    ("干净", "gan jing", "gān jìng"),
    ("干燥", "gan zao", "gān zào"),
    ("干杯", "gan bei", "gān bēi"),
    ("能干", "neng gan", "néng gàn"),
    ("实干", "shi gan", "shí gàn"),
    ("得意", "de yi", "dé yì"),
    ("得到", "de dao", "dé dào"),
    ("记得", "ji de", "jì de"),
    ("懂得", "dong de", "dǒng de"),
    ("舍得", "she de", "shě de"),
    ("值得", "zhi de", "zhí de"),
    ("难得", "nan de", "nán dé"),
    ("非得", "fei dei", "fēi děi"),
    ("总得", "zong dei", "zǒng děi"),
    ("就得", "jiu dei", "jiù děi"),
    ("必须得", "bi xu dei", "bì xū děi"),
    ("都城", "du cheng", "dū chéng"),
    ("首都", "shou du", "shǒu dū"),
    ("都市", "du shi", "dū shì"),
    ("成都", "cheng du", "chéng dū"),
    ("大都", "da dou", "dà dōu"),
    ("全都", "quan dou", "quán dōu"),
    ("我都", "wo dou", "wǒ dōu"),
    ("你都", "ni dou", "nǐ dōu"),
    ("他都", "ta dou", "tā dōu"),
    ("她都", "ta dou", "tā dōu"),
    ("大家", "da jia", "dà jiā"),
    ("大夫", "dai fu", "dài fu"),
    ("便宜", "pian yi", "pián yi"),
    ("方便", "fang bian", "fāng biàn"),
    ("随便", "sui bian", "suí biàn"),
    ("调皮", "tiao pi", "tiáo pí"),
    ("空调", "kong tiao", "kōng tiáo"),
    ("调理", "tiao li", "tiáo lǐ"),
    ("调解", "tiao jie", "tiáo jiě"),
    ("语调", "yu diao", "yǔ diào"),
    ("曲调", "qu diao", "qǔ diào"),
    ("声调", "sheng diao", "shēng diào"),
    ("强调", "qiang diao", "qiáng diào"),
    ("格调", "ge diao", "gé diào"),
    ("跑调", "pao diao", "pǎo diào"),
    ("倒下", "dao xia", "dǎo xià"),
    ("摔倒", "shuai dao", "shuāi dǎo"),
    ("晕倒", "yun dao", "yūn dǎo"),
    ("倒车", "dao che", "dào chē"),
    ("倒立", "dao li", "dào lì"),
    ("倒数", "dao shu", "dào shǔ"),
    ("头晕", "tou yun", "tóu yūn"),
    ("眩晕", "xuan yun", "xuàn yūn"),
    ("晕车", "yun che", "yùn chē"),
    ("晕船", "yun chuan", "yùn chuán"),
    ("红晕", "hong yun", "hóng yùn"),
    ("光晕", "guang yun", "guāng yùn"),
    ("头发", "tou fa", "tóu fa"),
    ("白发", "bai fa", "bái fà"),
    ("理发", "li fa", "lǐ fà"),
    ("发现", "fa xian", "fā xiàn"),
    ("出发", "chu fa", "chū fā"),
    ("发动", "fa dong", "fā dòng"),
    ("发呆", "fa dai", "fā dāi"),
    ("因为", "yin wei", "yīn wèi"),
    ("为了", "wei le", "wèi le"),
    ("为什么", "wei shen me", "wèi shén me"),
    ("以为", "yi wei", "yǐ wéi"),
    ("成为", "cheng wei", "chéng wéi"),
    ("作为", "zuo wei", "zuò wéi"),
    ("因为", "yin wei", "yīn wèi"),
    ("什么", "shen me", "shén me"),
    ("高兴", "gao xing", "gāo xìng"),
    ("兴奋", "xing fen", "xīng fèn"),
    ("兴致", "xing zhi", "xìng zhì"),
    ("兴趣", "xing qu", "xìng qù"),
    ("兴旺", "xing wang", "xīng wàng"),
    ("将来", "jiang lai", "jiāng lái"),
    ("将军", "jiang jun", "jiāng jūn"),
    ("将领", "jiang ling", "jiàng lǐng"),
    ("大将", "da jiang", "dà jiàng"),
    ("神将", "shen jiang", "shén jiàng"),
    ("天将", "tian jiang", "tiān jiàng"),
    ("二郎", "er lang", "èr láng"),
    ("如来", "ru lai", "rú lái"),
    ("朝阳", "zhao yang", "zhāo yáng"),
    ("朝霞", "zhao xia", "zhāo xiá"),
    ("朝气", "zhao qi", "zhāo qì"),
    ("朝着", "chao zhe", "cháo zhe"),
    ("朝代", "chao dai", "cháo dài"),
    ("背影", "bei ying", "bèi yǐng"),
    ("背后", "bei hou", "bèi hòu"),
    ("背包", "bei bao", "bēi bāo"),
    ("背负", "bei fu", "bēi fù"),
    ("背包客", "bei bao ke", "bēi bāo kè"),
    ("血汗", "xue han", "xuè hàn"),
    ("血液", "xue ye", "xuè yè"),
    ("热血", "re xue", "rè xuè"),
    ("流血", "liu xue", "liú xuè"),
    ("难受", "nan shou", "nán shòu"),
    ("难过", "nan guo", "nán guò"),
    ("苦难", "ku nan", "kǔ nàn"),
    ("灾难", "zai nan", "zāi nàn"),
    ("倔强", "jue jiang", "jué jiàng"),
    ("勉强", "mian qiang", "miǎn qiǎng"),
    ("强大", "qiang da", "qiáng dà"),
    ("坚强", "jian qiang", "jiān qiáng"),
    ("勉强", "mian qiang", "miǎn qiǎng"),
    ("心脏", "xin zang", "xīn zàng"),
    ("内脏", "nei zang", "nèi zàng"),
    ("肝脏", "gan zang", "gān zàng"),
    ("脏话", "zang hua", "zāng huà"),
    ("肮脏", "ang zang", "āng zāng"),
    ("胖子", "pang zi", "pàng zi"),
    ("发胖", "fa pang", "fā pàng"),
    ("咀嚼", "ju jue", "jǔ jué"),
    ("嚼劲", "jiao jin", "jiáo jìn"),
    ("吞咽", "tun yan", "tūn yàn"),
    ("哽咽", "geng ye", "gěng yè"),
    ("咽喉", "yan hou", "yān hóu"),
    ("下班", "xia ban", "xià bān"),
    ("加班", "jia ban", "jiā bān"),
    ("房间", "fang jian", "fáng jiān"),
    ("人间", "ren jian", "rén jiān"),
    ("时间", "shi jian", "shí jiān"),
    ("中间", "zhong jian", "zhōng jiān"),
    ("间隙", "jian xi", "jiàn xì"),
    ("间隔", "jian ge", "jiàn gé"),
    ("间接", "jian jie", "jiàn jiē"),
    ("挑拨离间", "tiao bo li jian", "tiǎo bō lí jiàn"),
    ("数落", "shu luo", "shǔ luo"),
    ("数量", "shu liang", "shù liàng"),
    ("数学", "shu xue", "shù xué"),
    ("数不清", "shu bu qing", "shǔ bù qīng"),
    ("弹琴", "tan qin", "tán qín"),
    ("吉他", "ji ta", "jí tā"),
    ("子弹", "zi dan", "zǐ dàn"),
    ("炸弹", "zha dan", "zhà dàn"),
    ("弹幕", "dan mu", "dàn mù"),
    ("空虚", "kong xu", "kōng xū"),
    ("空气", "kong qi", "kōng qì"),
    ("天空", "tian kong", "tiān kōng"),
    ("有空", "you kong", "yǒu kòng"),
    ("空白", "kong bai", "kòng bái"),
    ("空隙", "kong xi", "kòng xì"),
    ("空地", "kong di", "kòng dì"),
    ("应该", "ying gai", "yīng gāi"),
    ("应当", "ying dang", "yīng dāng"),
    ("答应", "da ying", "dā ying"),
    ("反应", "fan ying", "fǎn yìng"),
    ("应付", "ying fu", "yìng fu"),
    ("回应", "hui ying", "huí yìng"),
    ("适应", "shi ying", "shì yìng"),
    ("好听", "hao ting", "hǎo tīng"),
    ("好看", "hao kan", "hǎo kàn"),
    ("好玩", "hao wan", "hǎo wán"),
    ("好奇", "hao qi", "hào qí"),
    ("爱好", "ai hao", "ài hào"),
    ("喜好", "xi hao", "xǐ hào"),
    ("好客", "hao ke", "hào kè"),
    ("好胜", "hao sheng", "hào shèng"),
    ("看着", "kan zhe", "kàn zhe"),
    ("看守", "kan shou", "kān shǒu"),
    ("看护", "kan hu", "kān hù"),
    ("看门", "kan men", "kān mén"),
    ("只见", "zhi jian", "zhǐ jiàn"),
    ("只有", "zhi you", "zhǐ yǒu"),
    ("只是", "zhi shi", "zhǐ shì"),
    ("只要", "zhi yao", "zhǐ yào"),
    ("只能", "zhi neng", "zhǐ néng"),
    ("一只", "yi zhi", "yī zhī"),
    ("两只", "liang zhi", "liǎng zhī"),
    ("三只", "san zhi", "sān zhī"),
    ("单只", "dan zhi", "dān zhī"),
    ("船只", "chuan zhi", "chuán zhī"),
    ("地瓜", "di gua", "dì guā"),
    ("地方", "di fang", "dì fang"),
    ("地球", "di qiu", "dì qiú"),
    ("地铁", "di tie", "dì tiě"),
    ("地上", "di shang", "dì shang"),
    ("地下", "di xia", "dì xià"),
    ("土地", "tu di", "tǔ dì"),
    ("慢慢地", "man man de", "màn màn de"),
    ("轻轻地", "qing qing de", "qīng qīng de"),
    ("静静地", "jing jing de", "jìng jìng de"),
    ("偷偷地", "tou tou de", "tōu tōu de"),
    ("狠狠地", "hen hen de", "hěn hěn de"),
    ("悄悄地", "qiao qiao de", "qiāo qiāo de"),
    ("好好地", "hao hao de", "hǎo hǎo de"),
    ("稳稳地", "wen wen de", "wěn wěn de"),
    ("哈哈", "ha ha", "hā hā"),
    ("嘿嘿", "hei hei", "hēi hēi"),
    ("呵呵", "he he", "hē hē"),
    ("嗯哼", "en heng", "èn hēng"),
    ("哼唱", "heng chang", "hēng chàng"),
    ("冷哼", "leng heng", "lěng hēng"),
];

fn is_clause_separator(ch: char) -> bool {
    matches!(ch, '|' | '，' | ',' | '；' | ';')
}

fn is_cjk_ideograph(ch: char) -> bool {
    let c = ch as u32;
    matches!(
        c,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}

fn format_override_value(raw: &str, case: PinyinCase) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    match case {
        PinyinCase::Upper => normalized.to_ascii_uppercase(),
        PinyinCase::Lower => normalized.to_ascii_lowercase(),
        PinyinCase::ToneMark => normalized,
    }
}

fn format_single_hanzi(ch: char, case: PinyinCase) -> Option<String> {
    let py = ch.to_pinyin()?;
    match case {
        PinyinCase::Upper => Some(py.plain().to_ascii_uppercase()),
        PinyinCase::Lower => Some(py.plain().to_string()),
        PinyinCase::ToneMark => Some(py.with_tone().to_string()),
    }
}

fn convert_segment(segment: &str, opts: &PinyinOptions) -> String {
    let chars: Vec<char> = segment.chars().collect();
    let n = chars.len();
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 0usize;

    // Precompute max override key length in chars for bounded longest-prefix lookup.
    let max_override_len = opts
        .overrides
        .keys()
        .map(|k| k.chars().count())
        .max()
        .unwrap_or(0);
    let max_builtin_len = 4usize;

    while i < n {
        // 1. Try user/project overrides first (longest prefix match).
        if max_override_len > 0 {
            let max_try = max_override_len.min(n - i);
            let mut matched: Option<(usize, String)> = None;
            for len in (1..=max_try).rev() {
                let candidate: String = chars[i..i + len].iter().collect();
                if let Some(val) = opts.overrides.get(&candidate) {
                    matched = Some((len, format_override_value(val, opts.case)));
                    break;
                }
            }
            if let Some((len, val)) = matched {
                if !val.is_empty() {
                    tokens.push(val);
                }
                i += len;
                continue;
            }
        }

        // 2. Try built-in polyphone phrase table (longest prefix match, >= 2 chars).
        if is_cjk_ideograph(chars[i]) {
            let max_try = max_builtin_len.min(n - i);
            let mut matched: Option<(usize, &str, &str)> = None;
            for len in (2..=max_try).rev() {
                let candidate: String = chars[i..i + len].iter().collect();
                if let Some(&(_, plain, tone)) = BUILTIN_POLYPHONES
                    .iter()
                    .find(|&&(phrase, _, _)| phrase == candidate)
                {
                    matched = Some((len, plain, tone));
                    break;
                }
            }
            if let Some((len, plain, tone)) = matched {
                let formatted = match opts.case {
                    PinyinCase::Upper => plain.to_ascii_uppercase(),
                    PinyinCase::Lower => plain.to_string(),
                    PinyinCase::ToneMark => tone.to_string(),
                };
                tokens.push(formatted);
                i += len;
                continue;
            }

            // 3. Fallback single Hanzi via `pinyin` crate.
            if let Some(single) = format_single_hanzi(chars[i], opts.case) {
                tokens.push(single);
            }
            i += 1;
            continue;
        }

        // 4. Preserve contiguous ASCII alphanumeric words (e.g. "MV", "199", "OK", "DJ").
        if chars[i].is_ascii_alphanumeric() {
            let start = i;
            while i < n
                && (chars[i].is_ascii_alphanumeric()
                    || (chars[i] == '\'' && i + 1 < n && chars[i + 1].is_ascii_alphabetic()))
            {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let formatted = match opts.case {
                PinyinCase::Upper => word.to_ascii_uppercase(),
                PinyinCase::Lower | PinyinCase::ToneMark => word,
            };
            tokens.push(formatted);
            continue;
        }

        // Skip whitespace and non-separator punctuation cleanly.
        i += 1;
    }

    tokens.join(" ")
}

/// Converts Mandarin Chinese text (with optional mixed Latin/digits) to offline Pinyin.
///
/// When `opts.split_by_clause` is `true`, clauses separated by `|`, `，`, `,`, `；`, `;` are
/// converted individually and joined with `|` so [`crate::TextLayoutMode::SplitColumns`] aligns
/// each pinyin phrase directly under its corresponding Chinese phrase.
pub fn hanzi_to_pinyin(text: &str, opts: &PinyinOptions) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    if opts.split_by_clause {
        // Prefer explicit `|` if present; otherwise split on clause punctuation.
        let clauses: Vec<&str> = if trimmed.contains('|') {
            trimmed.split('|').collect()
        } else {
            trimmed.split(is_clause_separator).collect()
        };
        let converted: Vec<String> = clauses
            .into_iter()
            .map(|c| convert_segment(c.trim(), opts))
            .filter(|s| !s.is_empty())
            .collect();
        converted.join("|")
    } else {
        convert_segment(trimmed, opts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upper_opts(split: bool) -> PinyinOptions {
        PinyinOptions {
            case: PinyinCase::Upper,
            split_by_clause: split,
            overrides: HashMap::new(),
        }
    }

    #[test]
    fn converts_polyphone_lyric_phrases_accurately() {
        let opts = upper_opts(false);
        assert_eq!(hanzi_to_pinyin("唐长老", &opts), "TANG ZHANG LAO");
        assert_eq!(hanzi_to_pinyin("我都明了", &opts), "WO DOU MING LIAO");
        assert_eq!(hanzi_to_pinyin("睡觉", &opts), "SHUI JIAO");
        assert_eq!(hanzi_to_pinyin("细嚼慢咽", &opts), "XI JIAO MAN YAN");
        assert_eq!(hanzi_to_pinyin("还不够", &opts), "HAI BU GOU");
        assert_eq!(hanzi_to_pinyin("还是还有", &opts), "HAI SHI HAI YOU");
        assert_eq!(hanzi_to_pinyin("模样", &opts), "MU YANG");
        assert_eq!(hanzi_to_pinyin("兴风作浪", &opts), "XING FENG ZUO LANG");
        assert_eq!(hanzi_to_pinyin("虾兵蟹将", &opts), "XIA BING XIE JIANG");
        assert_eq!(hanzi_to_pinyin("心宽体胖", &opts), "XIN KUAN TI PANG");
        assert_eq!(hanzi_to_pinyin("咱俩", &opts), "ZAN LIA");
    }

    #[test]
    fn splits_clauses_with_pipe_for_split_columns() {
        let opts = upper_opts(true);
        assert_eq!(
            hanzi_to_pinyin("多喝牛奶，多补钙", &opts),
            "DUO HE NIU NAI|DUO BU GAI"
        );
        assert_eq!(
            hanzi_to_pinyin("不慌|不忙", &opts),
            "BU HUANG|BU MANG"
        );
    }

    #[test]
    fn supports_tone_mark_lower_and_custom_overrides() {
        let tone_opts = PinyinOptions {
            case: PinyinCase::ToneMark,
            split_by_clause: false,
            overrides: HashMap::new(),
        };
        assert_eq!(hanzi_to_pinyin("多喝牛奶", &tone_opts), "duō hē niú nǎi");
        assert_eq!(hanzi_to_pinyin("睡觉", &tone_opts), "shuì jiào");

        let mut custom = upper_opts(false);
        custom
            .overrides
            .insert("长老".to_string(), "CHANG LAO".to_string());
        assert_eq!(hanzi_to_pinyin("长老", &custom), "CHANG LAO");
    }

    #[test]
    fn preserves_ascii_numbers_and_words() {
        let opts = upper_opts(false);
        assert_eq!(
            hanzi_to_pinyin("光明南大街199号", &opts),
            "GUANG MING NAN DA JIE 199 HAO"
        );
        assert_eq!(hanzi_to_pinyin("OK没问题", &opts), "OK MEI WEN TI");
    }
}
