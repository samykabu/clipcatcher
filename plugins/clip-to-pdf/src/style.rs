//! How the document looks on paper. ClipCatcher refuses styling that could
//! load anything, so there is no `url()`, no `@import` and no `@font-face`.

use crate::Options;

pub(crate) fn sheet(options: &Options) -> String {
    let (paper, height) = match options.paper.as_str() {
        "Letter" => ("letter", "11in"),
        _ => ("A4", "297mm"),
    };
    let between = if options.new_page {
        ".clip{break-before:page}"
    } else {
        ".clip+.clip,.part+.clip{margin-top:12mm;padding-top:8mm;border-top:1px solid #c5d3d1}"
    };
    format!("@page{{size:{paper};{PAGE}}}.cover{{height:{height}}}{REST}{between}")
}

const PAGE: &str = "margin:22mm 20mm 20mm;@bottom-center{content:counter(page);font:9pt \"Segoe UI\",sans-serif;color:#506262}";

const REST: &str = r##"
@page cover{margin:0;@bottom-center{content:none}}
body{margin:0;font:11.5pt/1.65 Georgia,"Times New Roman",serif;color:#14292b;overflow-wrap:break-word}
h1,h2,h3,h4,h5,h6{font-family:Bahnschrift,"Segoe UI",sans-serif;line-height:1.25;break-after:avoid;margin:7mm 0 2mm}
h1{font-size:24pt;margin:0 0 2mm}
h2{font-size:16pt}
h3{font-size:13.5pt}
h4,h5,h6{font-size:12pt}
p,ul,ol,dl,table,pre,blockquote,figure{margin:0 0 4mm}
p,li{orphans:2;widows:2}
a{color:#0a6b5d;text-decoration-thickness:.5px;text-underline-offset:2px}
.cover{page:cover;box-sizing:border-box;padding:60mm 24mm 20mm;background:#0f2e31;color:#fff;break-after:page;overflow:hidden}
.cover p{font:13pt/1.5 "Segoe UI",sans-serif;color:#a9e8d3;margin:0 0 2mm}
.cover .title{font:40pt/1.2 Bahnschrift,"Segoe UI",sans-serif;color:#fff;margin:0 0 8mm;overflow-wrap:anywhere}
.contents{break-after:page}
.contents ol{padding:0;margin:6mm 0 0;list-style-position:inside}
.contents li{margin:0 0 3mm;font:11.5pt/1.5 "Segoe UI",sans-serif;break-inside:avoid}
.contents a{text-decoration:none}
.source{font:9.5pt/1.5 "Segoe UI",sans-serif;color:#506262;margin:0 0 7mm;overflow-wrap:anywhere;text-align:start}
[dir=rtl]>.source{text-align:right}
ul,ol{padding-inline-start:7mm;padding-inline-end:0}
li{margin:0 0 1mm}
li>ul,li>ol{margin:1mm 0}
blockquote{padding:1mm 6mm;background:#eef4f3;break-inside:avoid-page}
blockquote>:last-child{margin-bottom:0}
code,kbd{font-family:"Cascadia Mono",Consolas,monospace;font-size:.88em}
pre{font:9.5pt/1.5 "Cascadia Mono",Consolas,monospace;background:#eef4f3;padding:4mm;white-space:pre-wrap;overflow-wrap:anywhere;text-align:left}
pre code{font-size:1em}
table{border-collapse:collapse;max-width:100%;font:10pt/1.45 "Segoe UI",sans-serif}
th,td{border:1px solid #c5d3d1;padding:1.5mm 2.5mm;text-align:start;vertical-align:top;overflow-wrap:anywhere}
th{background:#eef4f3}
thead{display:table-header-group}
tr{break-inside:avoid}
img{display:block;max-width:100%;max-height:200mm;margin:0 auto 4mm;break-inside:avoid}
.no-picture{color:#506262;font-style:italic}
em:dir(rtl),i:dir(rtl),.no-picture:dir(rtl){font-style:normal;font-weight:600}
hr{border:0;border-top:1px solid #c5d3d1;margin:7mm 0}
[dir=rtl]{font-family:"Segoe UI",Tahoma,sans-serif;font-size:12.5pt;line-height:1.95}
[dir=rtl] [dir=rtl]{font-size:inherit}
h1[dir=rtl],[dir=rtl] h1{font-family:"Segoe UI",Tahoma,sans-serif;font-size:24pt;line-height:1.5}
h2[dir=rtl],[dir=rtl] h2{font-family:"Segoe UI",Tahoma,sans-serif;font-size:16pt;line-height:1.6}
h3[dir=rtl],[dir=rtl] h3{font-family:"Segoe UI",Tahoma,sans-serif;font-size:13.5pt;line-height:1.7}
.cover .title[dir=rtl]{font-family:"Segoe UI",Tahoma,sans-serif;font-size:36pt;line-height:1.5}
.contents li[dir=rtl]{font-size:12.5pt;line-height:1.7}
[dir=rtl] [dir=ltr]{font-family:Georgia,"Times New Roman",serif}
[dir=rtl] pre[dir=ltr],[dir=rtl] code[dir=ltr]{font-family:"Cascadia Mono",Consolas,monospace}
[dir=rtl] .source[dir=ltr]{font-family:"Segoe UI",sans-serif}
"##;
