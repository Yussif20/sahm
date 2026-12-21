// Arabic and English. Arabic is the source text: the pages are written in it,
// and the code calls L('عربي', 'English') for anything it builds.
// The language comes from the settings; it is kept in localStorage too so a
// page opens in it at once, without waiting for the settings.

const LANG = localStorage.getItem('sahm-lang') === 'en' ? 'en' : 'ar';

function L(ar, en) {
  return LANG === 'en' ? en : ar;
}

// Text in the pages (index.html, clip.html) -> English. Whitespace inside
// a text node is squeezed before it is looked up.
const EN = {
  'سهم': 'Sahm',
  'الصق رابط التحميل هنا': 'Paste a download link here',
  'يوتيوب وفيسبوك وتيك توك ومواقع تانية كتير': 'YouTube, Facebook, TikTok and many other sites',
  'روابط magnet وملفات .torrent': 'Magnet links and .torrent files',
  'هات كل الملفات اللي في صفحة وانت تختار': 'Get every file on a page and pick',
  'روابط كتير وإعدادات التحميل': 'Many links and download options',
  'الإعدادات': 'Settings',
  'لما الكل يخلص': 'When all are done',
  'أقصى سرعة لكل التحميلات والتورنت مع بعض': 'Top speed for all downloads and torrents together',
  'أقصى سرعة لكل التحميلات': 'Top speed for all downloads',
  'دوّر في التحميلات (Ctrl+F)': 'Search downloads (Ctrl+F)',
  'اللي اتحمّل بسهم': 'Downloaded with Sahm',
  'آخر 7 أيام': 'Last 7 days',
  'افتح الملف': 'Open file',
  'رابط جديد (الرابط القديم انتهى)': 'New link (the old one expired)',
  'رابط جديد': 'New link',
  'تفاصيل التورنت': 'Torrent details',
  'اتأكد إن الملف سليم': 'Check the file is intact',
  'افتح الفولدر': 'Open folder',
  'حدد السرعة': 'Limit speed',
  'امسح': 'Remove',
  'رابط صفحة الفيديو': 'Video page link',
  'الجودة': 'Quality',
  'الصق رابط magnet أو رابط ملف .torrent': 'Paste a magnet link or a .torrent link',
  'الصق رابط الصفحة': 'Paste the page link',
  'فلتر بالاسم أو الامتداد (مثلاً mp4)': 'Filter by name or extension (e.g. mp4)',
  'اقفل': 'Close',
  'تحميل': 'Download',
  'فيديو': 'Video',
  'تورنت': 'Torrent',
  'من صفحة': 'From a page',
  'متقدم': 'Advanced',
  'وصّل سهم بكروم': 'Connect Sahm to Chrome',
  'ركّب الإضافة، دقيقة واحدة': 'Install the extension, one minute',
  'اعرض': 'Show',
  'كل التحميلات': 'All downloads',
  'شغال': 'Active',
  'في الطابور': 'Queued',
  'متوقف': 'Paused',
  'خلص': 'Done',
  'فشل': 'Failed',
  'ولا حاجة': 'Nothing',
  'نيّم الكمبيوتر': 'Sleep the PC',
  'اقفل الكمبيوتر': 'Shut down the PC',
  'أقصى سرعة': 'Top speed',
  'في نسخة جديدة من سهم': 'A new version of Sahm is out',
  'حدّث دلوقتي': 'Update now',
  'التحميلات الشغالة هتكمّل لوحدها بعد التحديث.': 'Running downloads carry on by themselves after the update.',
  'السرعة الكلية': 'Total speed',
  'النهارده': 'Today',
  'الشهر ده': 'This month',
  'من الأول': 'All time',
  'مفيش تحميلات هنا': 'No downloads here',
  'الصق رابط فوق، أو اضغط Ctrl+V في أي حتة': 'Paste a link above, or press Ctrl+V anywhere',
  'الصق رابط ·': 'pastes a link ·',
  'دبل كليك': 'Double-click',
  'يفتح الملف اللي خلص ·': 'opens a finished file ·',
  'يخبّي سهم جنب الساعة · انسخ أي رابط تحميل وسهم هيسألك': 'hides Sahm by the clock · copy any download link and Sahm will ask',
  'تحميل جديد': 'New download',
  'الروابط': 'Links',
  '(كل رابط في سطر)': '(one per line)',
  'يتحفظ في': 'Save to',
  'اختار': 'Browse',
  'عدد الاتصالات': 'Connections',
  'ابدأ التحميل': 'Start download',
  'إلغاء': 'Cancel',
  'تحميل فيديو': 'Download a video',
  'هات الجودات': 'Get qualities',
  'عشان سهم يحمّل من مواقع الفيديو محتاج أدوات مجانية:': 'To download from video sites, Sahm needs free tools:',
  'و': 'and',
  '(حوالي 200 ميجا، مرة واحدة بس).': '(about 200 MB, only once).',
  'نزّل الأدوات': 'Get the tools',
  'نسخة yt-dlp اللي عندك قديمة، فالمواقع (خصوصاً يوتيوب) ممكن تظهر جودة واحدة بس أو تفشل.': 'Your yt-dlp is old, so sites (YouTube above all) may show only one quality or fail.',
  'حدّث yt-dlp دلوقتي': 'Update yt-dlp now',
  'بيقرا الصفحة ويجيب الجودات…': 'Reading the page and getting the qualities…',
  'لو المشكلة في يوتيوب غالباً yt-dlp محتاج تحديث.': 'If it is YouTube, yt-dlp most likely needs an update.',
  'حدّث yt-dlp': 'Update yt-dlp',
  'الفيديو ده جزء من قايمة تشغيل.': 'This video is part of a playlist.',
  'هات القايمة كلها': 'Get the whole playlist',
  'الترجمة': 'Subtitles',
  'ملف الترجمة (srt) بينزل جنب الفيديو بنفس الاسم، والمشغّل بيقراه لوحده.': 'The subtitle file (srt) is saved next to the video with the same name; players pick it up by themselves.',
  'اختار الكل': 'Select all',
  'شيل الكل': 'Clear all',
  'حطهم في فولدر باسم القايمة': 'Put them in a folder named after the playlist',
  'رقّم الملفات بترتيب القايمة (01 - ، 02 - …)': 'Number the files in playlist order (01 - , 02 - …)',
  'الجودة اللي هتختارها هتتحمّل لكل الفيديوهات، ولو فيديو مفيهوش الجودة دي هياخد أقرب جودة أقل منها.': 'The quality you pick is used for every video; a video without it gets the nearest lower one.',
  'حمّل': 'Download',
  'تحميل تورنت': 'Download a torrent',
  'هات الملفات': 'Get files',
  'أو': 'or',
  'افتح ملف .torrent من الجهاز': 'Open a .torrent file from this PC',
  'ممكن كمان تسحب ملف .torrent وترميه على سهم': 'You can also drop a .torrent file on Sahm',
  'بيدوّر على ناس شايلة التورنت ويجيب قايمة الملفات…': 'Looking for people sharing the torrent and getting its files…',
  'رابط الـ magnet ممكن ياخد لحد دقيقة أو اتنين لو التورنت مش مشهور.': 'A magnet link can take a minute or two if the torrent is not popular.',
  'سهم بيحمّل بس ومش بيرفع لحد بعد ما التحميل يخلص.': 'Sahm only downloads; it uploads nothing once the download is done.',
  'رابط جديد للتحميل': 'New link for the download',
  'سهم مستني الرابط من المتصفح': 'Sahm is waiting for the link from the browser',
  'افتح الصفحة اللي حمّلت منها الملف تاني ودوس على رابط التحميل عادي، وسهم هيمسكه لوحده. أو انسخ الرابط الجديد والصقه هنا. في الحالتين سهم هيتأكد إنه نفس الملف ويكمّل من مكان ما وقف.': 'Open the page you downloaded the file from and click its download link as usual; Sahm catches it by itself. Or copy the new link and paste it here. Either way Sahm checks it is the same file and carries on from where it stopped.',
  'الرابط الجديد': 'New link',
  'كمّل بالرابط الجديد': 'Continue with the new link',
  'ركّب إضافة سهم في كروم': 'Install the Sahm extension in Chrome',
  '3 خطوات بس، ومرة واحدة.': 'Just 3 steps, only once.',
  'افتح صفحة الإضافات في كروم': 'Open the extensions page in Chrome',
  'افتح كروم': 'Open Chrome',
  'شغّل': 'Turn on',
  '(وضع المطوّر) من فوق على اليمين': 'at the top right',
  'دوس': 'Click',
  'واختار فولدر الإضافة. الصق المكان ده في خانة العنوان فوق:': 'and pick the extension folder. Paste this path into the address box at the top:',
  'انسخ المكان': 'Copy path',
  'مستني الإضافة توصل…': 'Waiting for the extension to connect…',
  'لما سهم يتحدّث، اقفل كروم وافتحه عشان الإضافة تاخد آخر نسخة.': 'After Sahm updates, restart Chrome so the extension picks up the new version.',
  '✓ الإضافة اشتغلت': '✓ The extension works',
  'من هنا ورايح التحميلات اللي في كروم هتيجي لسهم. وقرّب الماوس من أي فيديو هتلاقي زرار "حمّل بسهم".': 'From now on, Chrome\'s downloads come to Sahm. Hover over any video for a "Download with Sahm" button.',
  'تمام': 'Done',
  'هات الملفات من صفحة': 'Get files from a page',
  'بيقرا الصفحة ويشوف حجم كل ملف…': 'Reading the page and checking each file\'s size…',
  'اخفي الصور الصغيرة': 'Hide small pictures',
  'اختار الظاهر': 'Select shown',
  'يتحفظوا في': 'Save to',
  'الحالة': 'Status',
  'اتحمّل': 'Downloaded',
  'سرعة التحميل': 'Download speed',
  'سرعة الرفع': 'Upload speed',
  'رفعت للناس': 'Uploaded',
  'الوقت الباقي': 'Time left',
  'بتحمّل من': 'Downloading from',
  'اتضاف': 'Added',
  'الفولدر': 'Folder',
  'الملفات': 'Files',
  'الناس': 'Peers',
  'احفظ الاختيار': 'Save selection',
  'التحميل': 'Downloads',
  'فولدر التحميل': 'Download folder',
  'عدد الاتصالات لكل تحميل': 'Connections per download',
  'أكتر = أسرع غالباً، بس في سيرفرات بتمنع الاتصالات الكتير': 'More is usually faster, but some servers block many connections',
  'كام تحميل يشتغلوا في نفس الوقت': 'Downloads running at once',
  'الباقي يستنى في الطابور ويبدأ لوحده': 'The rest wait in the queue and start by themselves',
  'أقصى سرعة لكل التحميلات مع بعض': 'Top speed for all downloads together',
  'عشان النت ما يقعش على باقي اللي في البيت. التورنت داخل فيها.': 'So the rest of the house still has internet. Torrents count too.',
  'رتّب الملفات في فولدرات حسب نوعها': 'Sort files into folders by type',
  'Videos، Music، Programs، Compressed…': 'Videos, Music, Programs, Compressed…',
  'الجدولة': 'Schedule',
  'التحميلات اللي في الطابور تبدأ في وقت معيّن بس': 'Queued downloads start only at set times',
  'من': 'From',
  'لحد': 'to',
  'سيب "لحد" فاضي لو عايزه يكمّل لحد ما يخلص. ولو الوقت خلص والتحميل لسه شغال، هيرجع الطابور ويكمّل في الميعاد الجاي.': 'Leave "to" empty to keep going until done. If time runs out mid-download, it goes back to the queue and resumes next time.',
  'التورنت': 'Torrents',
  'كمّل ارفع للناس بعد ما التورنت يخلص': 'Keep sharing after a torrent finishes',
  'التورنت شغال بالمشاركة: اللي بتحمّل منهم بيستفيدوا لو رفعت ليهم شوية. وتقدر توقّف أي واحد من زرار الإيقاف بتاعه.': 'Torrents run on sharing: the people you download from benefit if you upload a little back. You can stop any one from its pause button.',
  'أقصى سرعة رفع للتورنت': 'Torrent upload limit',
  'عشان الرفع ما يبطّأش النت عندك': 'So uploading does not slow your internet',
  'عام': 'General',
  'راقب الروابط اللي بتنسخها': 'Watch links you copy',
  'لما تنسخ رابط ملف أو فيديو في أي برنامج، يطلعلك كارت صغير جنب الساعة يسألك تحمّله': 'Copy a file or video link in any app and a small card by the clock offers to download it',
  'إشعار من الويندوز لما التحميل يخلص أو يفشل': 'Windows notification when a download finishes or fails',
  'شغّل سهم مع الويندوز': 'Start Sahm with Windows',
  'بيفضل مستخبي جنب الساعة': 'It stays hidden by the clock',
  'دوّر على نسخ جديدة من سهم لوحده': 'Check for new versions of Sahm automatically',
  'بيقولّك بس، ومش بيحدّث غير لما تدوس': 'It only tells you; it updates when you click',
  'نسخة سهم': 'Sahm version',
  'دوّر على تحديث': 'Check for updates',
  'إضافة كروم': 'Chrome extension',
  'خطوات التركيب': 'Setup steps',
  'أدوات الفيديو': 'Video tools',
  'نزّل / حدّث': 'Get / update',
  'اللغة · Language': 'Language · اللغة',
  'العربية': 'العربية',
  'حفظ': 'Save',
  'كل التحميلات خلصت. لو مش عايز كده دوس إلغاء.': 'All downloads are done. Click Cancel if you don\'t want this.',
  'البصمة اللي مكتوبة على صفحة التحميل': 'The hash shown on the download page',
  'لو سيبتها فاضية، سهم هيحسب بصمة SHA-256 وتقارنها انت بعينك.': 'Leave it empty and Sahm computes the SHA-256 for you to compare by eye.',
  'انسخ': 'Copy',
  'اتأكد': 'Check',
  'أقصى سرعة للتحميل ده': 'Top speed for this download',
  'تطبيق': 'Apply',
  'تمسح التحميل ده؟': 'Remove this download?',
  'امسح الملف من الجهاز كمان': 'Also delete the file from this PC',
  'تقدر ترجّعها من الإعدادات': 'You can turn it back on in Settings',
  'نسخت رابط تحميل': 'You copied a download link',
  'حمّل بسهم': 'Download with Sahm',
  'تجاهل': 'Ignore',
  'وقّف المراقبة': 'Stop watching',
};

const ARABIC = /[\u0600-\u06FF]/;

function translateText(text) {
  const core = text.replace(/\s+/g, ' ').trim();
  const en = EN[core];
  if (en === undefined) {
    console.warn('i18n: no English for', core);
    return text;
  }
  // Keep the spaces around it, they separate it from <b> and friends.
  return (/^\s/.test(text) ? ' ' : '') + en + (/\s$/.test(text) ? ' ' : '');
}

function translatePage(root = document) {
  document.documentElement.lang = LANG;
  document.documentElement.dir = LANG === 'en' ? 'ltr' : 'rtl';
  if (LANG !== 'en') return;
  const walk = (node) => {
    if (node.nodeType === Node.TEXT_NODE) {
      if (ARABIC.test(node.nodeValue)) node.nodeValue = translateText(node.nodeValue);
      return;
    }
    if (node.nodeType === Node.ELEMENT_NODE) {
      if (node.tagName === 'SCRIPT' || node.tagName === 'STYLE') return;
      for (const attr of ['title', 'placeholder', 'aria-label']) {
        const v = node.getAttribute(attr);
        if (v && ARABIC.test(v)) node.setAttribute(attr, translateText(v));
      }
      if (node.tagName === 'TEMPLATE') walk(node.content);
    }
    for (const child of node.childNodes) walk(child);
  };
  walk(root === document ? document.documentElement : root);
}

// Settings know the language; a page opened before they said so catches up.
function adoptLanguage(lang) {
  const want = lang === 'en' ? 'en' : 'ar';
  localStorage.setItem('sahm-lang', want);
  if (want !== LANG) location.reload();
}

translatePage();
