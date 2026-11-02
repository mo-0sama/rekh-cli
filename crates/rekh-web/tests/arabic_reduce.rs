use scout_web::reduce::reduce_markdown;

#[test]
fn arabic_text_is_split_into_sentences_and_ranked_by_query() {
    let md = "# التوثيق\n\nتوفر المكتبة واجهة للاتصال بقاعدة البيانات. تدعم المكتبة التخزين المؤقت للنتائج. \
        يمكن ضبط مهلة الاتصال من ملف الإعدادات؟ نعم يمكن ذلك. \
        تاريخ المشروع يبدأ في عام ألفين. شكراً لكل من ساهم في المشروع.\n";
    let out = reduce_markdown(md, Some("مهلة الاتصال الإعدادات"), 25);
    assert!(
        out.contains("مهلة الاتصال"),
        "relevant sentence dropped:\n{out}"
    );
    assert!(
        !out.contains("شكراً لكل من ساهم"),
        "irrelevant sentence kept:\n{out}"
    );
}
