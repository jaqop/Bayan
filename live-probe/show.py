import json, sys
# the rows of src/render/direction_tests.rs, as a program would print them
rows = ["$ مرحبا README", "~/مشاريع $ echo مرحبا", "C:\\مشاريع> مرحبا README ثم", "Read مرحبا in README",
 "شغّل cargo test", "3 كتب جديدة", "1. أولا", "12:نص عربي", "id;الاسم;city", "تقرير.pdf  صورة.png  main.rs",
 "2026-12-28 20:52:05 [WARN] فرق في رصيد الصفحة #141 بمقدار 0.05 SAR", "20:52:05 [ERROR] فشل قراءة الملف",
 "a1b2c3d إصلاح مشكلة API في لوحة التحكم", "error: لم يتم العثور على الملف 'main.rs' (السطر ٤٢ من 128)",
 "هذه أخطاء كثيرة في الملف README ثم انتهى", "vim: \ufee3\ufeae\ufea3\ufe92\ufe8e README", "┌──────┬──────┐", "│ abc  │ def  │", "└──────┴──────┘"]
sys.stdout.reconfigure(encoding='utf-8')
print('\n'.join(rows))
