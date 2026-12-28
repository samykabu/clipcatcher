// Words for the sample data. All of it is made up.
import { nth } from "../engine/util.ts";

export const TAGS = ["local-first", "files", "reading", "interfaces", "markdown", "backup", "rust", "sqlite", "sync", "typography"];

const SENTENCES = [
  "The useful question is not which tool is best, but what happens to the work when the tool is gone.",
  "Most of the advice fits on an index card; the hard part is doing it every week.",
  "A plain folder is easy to copy, easy to search and easy to hand to someone else.",
  "The examples are small on purpose, so each one can be tried in an afternoon.",
  "Nothing here needs an account, and everything keeps working without a network.",
  "The author keeps a short list of what failed, which is the most useful part.",
  "Read it once for the idea and a second time for the details in the margins.",
  "Where the trade-offs are real, the piece says so instead of picking a winner.",
  "The same habit shows up in good software and in good notebooks: leave a way out.",
  "It ends with three things to try, none of which takes more than ten minutes.",
];

export function body(title: string, seed: number, links: string[] = []): string {
  const s = (i: number) => nth(SENTENCES, seed + i);
  const see = links.length ? `\n\nSee also ${links.map((l) => `[[${l}]]`).join(" and ")}.` : "";
  return `${title} starts from a simple observation. ${s(0)}\n\n${s(3)} ${s(5)}\n\n## What to keep\n\n- ${s(7)}\n- ${s(8)}${see}\n`;
}

/** Bodies written by hand for the clips the design shows. */
export const FEATURED: Record<string, string> = {
  "Your files should outlive the app":
    "Software comes and goes. The notes you wrote in it should not go with it.\n\nThe test is short: close the app, open the folder, and see whether you can still read everything with a plain text editor. If you can, the app is a guest in your files and not their landlord.\n\n## Three checks\n\n- Is each note one file with a name you would recognise?\n- Do pictures sit beside the note that uses them?\n- Does a copy of the folder work on another computer?\n\nTwo companion pieces go deeper: [[Merging edits without a server]] and [[SQLite as a document format]].\n",
  "Merging edits without a server":
    "Two people change the same note on a train, both offline. Who wins when they meet again?\n\nThe honest answer is that nobody should lose. The piece walks through merging by position, then by intent, and shows where each one surprises people.\n\nIt builds on [[Your files should outlive the app]]: a merge only helps if the result is still a file you can open.\n",
  "SQLite as a document format":
    "A document can be a database, as long as it is one file you can copy.\n\nSQLite gives you atomic saves, fast search and a format that will still open in thirty years. The cost is that a text editor cannot read it, so keep an export close by.\n\n> One file, many readers, no server.\n\nRelated: [[One file, many readers]].\n",
  "Menus that remember":
    "A menu that moves its items around is a menu you have to read every time.\n\nRemembering works better in small ways: the last folder used, the last export format, the size of a window. Each one saves a second and none of them hides anything.\n",
  "A folder is an interface":
    "Before there were apps for notes there were folders, and people were fine.\n\nA folder has names, dates and an order. It can be sorted, searched, copied and shared without learning anything new. Treat it as the first screen of your product.\n\nSee [[Menus that remember]] for the small habits, and [[Your files should outlive the app]] for the reason behind them.\n",
  "A week with plain text journals":
    "Seven days, one file a day, no template.\n\nBy Wednesday the entries were shorter and more honest. By Sunday the only tool that mattered was search.\n\nWhat helped most was the naming habit from [[A folder is an interface]]. A longer write-up is planned in [[Notebook of the year]].\n",
};

export const ARABIC: { title: string; body: string }[] = [
  {
    title: "ملفّاتك لك، فلا تتركها رهينة تطبيق",
    body: "لنفترض أنّ تطبيق الملاحظات الذي تحبّه أغلق أبوابه غداً. ماذا يبقى معك؟ إن كانت ملاحظاتك ملفّات نصّية عادية في مجلّد على حاسوبك، فلن يتغيّر شيء تقريباً: تفتحها بأيّ محرّر وتكمل يومك.\n\nالمشكلة تبدأ حين يكون المخرج الوحيد زرّ «تصدير» لم يجرّبه أحد. جرّبه اليوم قبل أن تحتاج إليه، وانظر: هل تخرج الصور؟ هل تبقى الروابط بين الملاحظات سليمة؟\n\nالقاعدة بسيطة: التطبيق ضيف على ملفّاتك، وليس العكس. انظر أيضاً [[مجلّد واحد يكفيك وزيادة]].\n",
  },
  {
    title: "خلاصات RSS لم تمت، نحن فقط نسيناها",
    body: "كلّ بضع سنوات يعلن أحدهم وفاة RSS، ثم نكتشف أنّ المدوّنات والصحف ومعظم برامج البودكاست ما زالت تنشر خلاصاتها بهدوء، كأنّ شيئاً لم يكن.\n\nما الذي تقدّمه الخلاصة؟ قائمة بما نُشر، مرتّبة بالتاريخ، بلا خوارزمية تقرّر عنك ما يستحقّ القراءة. أنت تختار المصادر، وأنت تقرّر متى تتوقّف.\n\nلها حدودها طبعاً: بعض المواقع ينشر ملخّصاً قصيراً فقط، وبعضها لا يوفّر خلاصة أصلاً. لكن ابدأ بخمسة مصادر تثق بها، وسترى كم يهدأ الضجيج.\n",
  },
  {
    title: "مجلّد واحد يكفيك وزيادة",
    body: "قبل أن تبني شجرة مجلّدات من سبعة مستويات، اسأل نفسك: متى كانت آخر مرّة وصلت فيها إلى ملفّ بالتنقّل بين المجلّدات، لا بالبحث؟\n\nمجلّد واحد وأسماء واضحة يكفيان في أغلب الأيام. أضف مجلّداً جديداً حين تشعر بالحاجة فعلاً، لا حين تتوقّع أنّك ستحتاجه يوماً ما. التنظيم المسبق ممتع، لكنه في الغالب تأجيل أنيق للعمل.\n\nوالاسم الجيّد يحمل نصف المهمّة، كما في [[اسم الملفّ نصف التنظيم]].\n",
  },
  {
    title: "اسم الملفّ نصف التنظيم",
    body: "اسم مثل «ملاحظة جديدة 3» لا يخبرك بشيء بعد أسبوع. اسم مثل «2026-12-20 مراجعة خطّة النسخ الاحتياطي» يخبرك بالتاريخ والموضوع قبل أن تفتح الملفّ.\n\nابدأ بالتاريخ بصيغة سنة-شهر-يوم فتترتّب الملفّات زمنياً من تلقاء نفسها، ثم اكتب الموضوع بكلمات كنت ستبحث عنها فعلاً.\n\nلا تحتاج إلى نظام معقّد. تحتاج إلى عادة صغيرة تلتزم بها.\n",
  },
  {
    title: "لماذا تستحقّ الملاحظات النصّية البسيطة نسخة احتياطية خارج كلّ تطبيق تستخدمه مهما بدا موثوقاً",
    body: "النصّ البسيط لا يحتاج إلى إذن من أحد كي يُفتح. ملفّ كُتب قبل عشرين سنة ما زال يُقرأ اليوم على أيّ جهاز، وهذا ما لا تضمنه معظم الصيغ الخاصّة.\n\nلكنّ الصيغة وحدها لا تحمي من قرص يتعطّل أو حساب يُغلق. انسخ المجلّد إلى مكان ثانٍ، وجرّب الاستعادة مرّة على الأقلّ؛ فالنسخة التي لم تُختبر مجرّد أمل.\n",
  },
];

export const ARABIC_ARTICLES = [
  "قائمة القراءة ليست واجباً مدرسياً", "كيف تختار خمسة مصادر وتكتفي بها", "النسخ الاحتياطي: جرّب الاستعادة أولاً",
  "لماذا نعود إلى التدوين الشخصي", "الملاحظات القصيرة تكسب على المدى الطويل", "متى يكون الجدول أفضل من قاعدة بيانات",
  "اكتب أولاً ثم رتّب", "قراءة أقلّ، فهم أكثر", "ما الذي يجعل الواجهة هادئة",
];
export const ARABIC_EXCERPTS = [
  "قائمة القراءة دعوة مفتوحة، لا عقد ملزم. احذف منها ما فقد بريقه دون أيّ شعور بالذنب.",
  "خمسة مصادر تقرؤها فعلاً خير من خمسين تتراكم عناوينها دون أن تُفتح.",
  "فكرة صغيرة وتجربة عملية تستطيع تطبيقها اليوم، ثم الحكم عليها بنفسك.",
];

/** Folder -> titles of the clips of the Personal vault that are not in the Archive folder. */
export const PERSONAL_TITLES: Record<string, string[]> = {
  "Inbox": [
    "Notes on keeping a reading inbox small", "Why I stopped starring things", "The case for boring file names",
    "A calmer way to follow the news", "What a good export looks like", "Small tools, long lives",
  ],
  "Engineering/Local-first": [
    "Your files should outlive the app", "Merging edits without a server", "Local-first, five years on",
    "Sync is a feature, not a place", "What happens to your notes when the company closes",
    "Conflict-free does not mean surprise-free", "A backup you have never restored is a hope", "Plain folders as an API",
    "The exit comes before the entrance",
  ],
  "Engineering/Databases": [
    "SQLite as a document format", "One file, many readers", "Write-ahead logs explained with a notebook",
    "Indexes are a promise about questions", "When a table is enough",
  ],
  "Engineering/Rust": [
    "Error handling that reads like prose", "Lifetimes without the fear", "A small parser in an afternoon",
    "Traits as a vocabulary", "Shipping a single binary", "Async, slowly", "Fearless refactoring in practice",
    "Testing the edges first", "The cost of a clone",
  ],
  "Design/Interfaces": [
    "Menus that remember", "A folder is an interface", "Empty states are a first lesson", "Undo is kinder than a warning",
    "The keyboard is a second door", "Lists that keep their place", "Quiet defaults",
  ],
  "Design/Typography": [
    "Line length and the tired eye", "Numbers that line up", "Setting Arabic and Latin side by side", "A scale with fewer sizes",
  ],
  "Research/Reading habits": [
    "A week with plain text journals", "Finishing fewer, better things", "Notes that argue back", "The slow web is still here",
    "Re-reading as a habit", "How I file what I read", "An hour without tabs", "What to do with a hundred open tabs",
  ],
};

const TOPICS = [
  "Offline maps", "Paper notebooks", "Library catalogues", "Version control", "Email filters", "Bookmarks", "Text editors",
  "Backups", "File formats", "Search engines", "Newsletters", "Reading speed", "Annotation", "Spaced repetition",
  "Digital gardens", "Web archives", "Tagging", "Calendars", "Command lines", "Static sites", "Feeds",
];
const ANGLES = [
  "a short history", "what still works", "five lessons", "a field guide", "the hidden costs", "a second look",
  "questions worth asking", "the simple version", "mistakes I keep seeing", "how teams use them", "a reading list",
  "the quiet revival", "what the data says", "an interview", "a case study", "myths and facts", "getting started",
  "ten years later", "the long view", "small experiments",
];

/** Up to 420 different titles for the big folders. */
export function archiveTitle(i: number): string {
  return `${nth(TOPICS, i)}: ${nth(ANGLES, Math.floor(i / TOPICS.length))}`;
}

export const FEED_ARTICLES: Record<string, string[]> = {
  "Field Notes": [
    "Reading lists are not to-do lists", "The notebook you will actually open", "A margin is a place to think",
    "Filing is a kind of reading", "What a week of notes looks like", "The second read is the real one",
    "Keeping a commonplace book", "Small rituals for long projects", "On finishing things",
  ],
  "Rust Weekly": [
    "What borrow checking teaches about ownership", "Error types that explain themselves", "A tour of the new borrow rules",
    "Small crates, sharp edges", "Compile times, measured", "Writing a file watcher", "Iterators as sentences",
    "When to reach for unsafe", "Cargo workspaces in practice",
  ],
  "Small Databases": [
    "One file is a fine database", "Reading a query plan like a map", "Backups you can test in a minute",
    "Full-text search without a server", "Migrations that can stop halfway", "The cost of an index",
    "Dates, time zones and regret", "Schema as documentation", "Counting quickly",
  ],
  "Quiet Interfaces": [
    "The button that does less", "Defaults are decisions", "A list should keep its place", "Loading states people believe",
    "Words on buttons", "What to show when there is nothing", "Keyboard first, mouse welcome", "Settings nobody opens",
    "Calm colour",
  ],
  "Sync Papers": [
    "Clocks you can trust a little", "Merging lists without tears", "What offline-first costs", "A survey of text merging",
    "Sync over a folder", "Tombstones and their upkeep", "Peer to peer in a living room", "Snapshots versus logs",
    "Measuring convergence",
  ],
};

export const ENGLISH_EXCERPTS = [
  "A short piece with one clear idea and a worked example you can try today.",
  "What changed, what stayed the same, and what is worth your time this week.",
  "Notes from practice, with the trade-offs stated plainly and nothing to sell.",
];
