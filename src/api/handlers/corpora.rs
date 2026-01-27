use axum::Json;

use crate::models::domain::{Book, CorporaResponse, Corpus};

/// Get all available corpora and their books
#[utoipa::path(
    get,
    path = "/v1/corpora",
    responses(
        (status = 200, description = "List of corpora with their books", body = CorporaResponse)
    ),
    tag = "Metadata"
)]
pub async fn get_corpora() -> Json<CorporaResponse> {
    Json(CorporaResponse {
        corpora: vec![
            Corpus {
                id: "bible".into(),
                name: "Bible".into(),
                books: get_bible_books(),
            },
            Corpus {
                id: "af".into(),
                name: "Apostolic Fathers".into(),
                books: get_af_books(),
            },
        ],
    })
}

fn get_bible_books() -> Vec<Book> {
    vec![
        // Old Testament
        Book { id: 1, name: "Genesis".into(), abbreviation: "GEN".into(), chapters: 50 },
        Book { id: 2, name: "Exodus".into(), abbreviation: "EXO".into(), chapters: 40 },
        Book { id: 3, name: "Leviticus".into(), abbreviation: "LEV".into(), chapters: 27 },
        Book { id: 4, name: "Numbers".into(), abbreviation: "NUM".into(), chapters: 36 },
        Book { id: 5, name: "Deuteronomy".into(), abbreviation: "DEU".into(), chapters: 34 },
        Book { id: 6, name: "Joshua".into(), abbreviation: "JOS".into(), chapters: 24 },
        Book { id: 7, name: "Judges".into(), abbreviation: "JDG".into(), chapters: 21 },
        Book { id: 8, name: "Ruth".into(), abbreviation: "RUT".into(), chapters: 4 },
        Book { id: 9, name: "1 Samuel".into(), abbreviation: "1SA".into(), chapters: 31 },
        Book { id: 10, name: "2 Samuel".into(), abbreviation: "2SA".into(), chapters: 24 },
        Book { id: 11, name: "1 Kings".into(), abbreviation: "1KI".into(), chapters: 22 },
        Book { id: 12, name: "2 Kings".into(), abbreviation: "2KI".into(), chapters: 25 },
        Book { id: 13, name: "1 Chronicles".into(), abbreviation: "1CH".into(), chapters: 29 },
        Book { id: 14, name: "2 Chronicles".into(), abbreviation: "2CH".into(), chapters: 36 },
        Book { id: 15, name: "Ezra".into(), abbreviation: "EZR".into(), chapters: 10 },
        Book { id: 16, name: "Nehemiah".into(), abbreviation: "NEH".into(), chapters: 13 },
        Book { id: 17, name: "Esther".into(), abbreviation: "EST".into(), chapters: 10 },
        Book { id: 18, name: "Job".into(), abbreviation: "JOB".into(), chapters: 42 },
        Book { id: 19, name: "Psalms".into(), abbreviation: "PSA".into(), chapters: 150 },
        Book { id: 20, name: "Proverbs".into(), abbreviation: "PRO".into(), chapters: 31 },
        Book { id: 21, name: "Ecclesiastes".into(), abbreviation: "ECC".into(), chapters: 12 },
        Book { id: 22, name: "Song of Songs".into(), abbreviation: "SNG".into(), chapters: 8 },
        Book { id: 23, name: "Isaiah".into(), abbreviation: "ISA".into(), chapters: 66 },
        Book { id: 24, name: "Jeremiah".into(), abbreviation: "JER".into(), chapters: 52 },
        Book { id: 25, name: "Lamentations".into(), abbreviation: "LAM".into(), chapters: 5 },
        Book { id: 26, name: "Ezekiel".into(), abbreviation: "EZK".into(), chapters: 48 },
        Book { id: 27, name: "Daniel".into(), abbreviation: "DAN".into(), chapters: 12 },
        Book { id: 28, name: "Hosea".into(), abbreviation: "HOS".into(), chapters: 14 },
        Book { id: 29, name: "Joel".into(), abbreviation: "JOL".into(), chapters: 3 },
        Book { id: 30, name: "Amos".into(), abbreviation: "AMO".into(), chapters: 9 },
        Book { id: 31, name: "Obadiah".into(), abbreviation: "OBA".into(), chapters: 1 },
        Book { id: 32, name: "Jonah".into(), abbreviation: "JON".into(), chapters: 4 },
        Book { id: 33, name: "Micah".into(), abbreviation: "MIC".into(), chapters: 7 },
        Book { id: 34, name: "Nahum".into(), abbreviation: "NAM".into(), chapters: 3 },
        Book { id: 35, name: "Habakkuk".into(), abbreviation: "HAB".into(), chapters: 3 },
        Book { id: 36, name: "Zephaniah".into(), abbreviation: "ZEP".into(), chapters: 3 },
        Book { id: 37, name: "Haggai".into(), abbreviation: "HAG".into(), chapters: 2 },
        Book { id: 38, name: "Zechariah".into(), abbreviation: "ZEC".into(), chapters: 14 },
        Book { id: 39, name: "Malachi".into(), abbreviation: "MAL".into(), chapters: 4 },
        // New Testament
        Book { id: 40, name: "Matthew".into(), abbreviation: "MAT".into(), chapters: 28 },
        Book { id: 41, name: "Mark".into(), abbreviation: "MRK".into(), chapters: 16 },
        Book { id: 42, name: "Luke".into(), abbreviation: "LUK".into(), chapters: 24 },
        Book { id: 43, name: "John".into(), abbreviation: "JHN".into(), chapters: 21 },
        Book { id: 44, name: "Acts".into(), abbreviation: "ACT".into(), chapters: 28 },
        Book { id: 45, name: "Romans".into(), abbreviation: "ROM".into(), chapters: 16 },
        Book { id: 46, name: "1 Corinthians".into(), abbreviation: "1CO".into(), chapters: 16 },
        Book { id: 47, name: "2 Corinthians".into(), abbreviation: "2CO".into(), chapters: 13 },
        Book { id: 48, name: "Galatians".into(), abbreviation: "GAL".into(), chapters: 6 },
        Book { id: 49, name: "Ephesians".into(), abbreviation: "EPH".into(), chapters: 6 },
        Book { id: 50, name: "Philippians".into(), abbreviation: "PHP".into(), chapters: 4 },
        Book { id: 51, name: "Colossians".into(), abbreviation: "COL".into(), chapters: 4 },
        Book { id: 52, name: "1 Thessalonians".into(), abbreviation: "1TH".into(), chapters: 5 },
        Book { id: 53, name: "2 Thessalonians".into(), abbreviation: "2TH".into(), chapters: 3 },
        Book { id: 54, name: "1 Timothy".into(), abbreviation: "1TI".into(), chapters: 6 },
        Book { id: 55, name: "2 Timothy".into(), abbreviation: "2TI".into(), chapters: 4 },
        Book { id: 56, name: "Titus".into(), abbreviation: "TIT".into(), chapters: 3 },
        Book { id: 57, name: "Philemon".into(), abbreviation: "PHM".into(), chapters: 1 },
        Book { id: 58, name: "Hebrews".into(), abbreviation: "HEB".into(), chapters: 13 },
        Book { id: 59, name: "James".into(), abbreviation: "JAS".into(), chapters: 5 },
        Book { id: 60, name: "1 Peter".into(), abbreviation: "1PE".into(), chapters: 5 },
        Book { id: 61, name: "2 Peter".into(), abbreviation: "2PE".into(), chapters: 3 },
        Book { id: 62, name: "1 John".into(), abbreviation: "1JN".into(), chapters: 5 },
        Book { id: 63, name: "2 John".into(), abbreviation: "2JN".into(), chapters: 1 },
        Book { id: 64, name: "3 John".into(), abbreviation: "3JN".into(), chapters: 1 },
        Book { id: 65, name: "Jude".into(), abbreviation: "JUD".into(), chapters: 1 },
        Book { id: 66, name: "Revelation".into(), abbreviation: "REV".into(), chapters: 22 },
    ]
}

fn get_af_books() -> Vec<Book> {
    vec![
        Book { id: 1001, name: "1 Clement".into(), abbreviation: "1CLEM".into(), chapters: 65 },
        Book { id: 1002, name: "2 Clement".into(), abbreviation: "2CLEM".into(), chapters: 20 },
        Book { id: 1003, name: "Barnabas".into(), abbreviation: "BARN".into(), chapters: 21 },
        Book { id: 1004, name: "Didache".into(), abbreviation: "DID".into(), chapters: 16 },
        Book { id: 1005, name: "Diognetus".into(), abbreviation: "DIOG".into(), chapters: 12 },
        Book { id: 1006, name: "Ignatius to Ephesians".into(), abbreviation: "IGNEPH".into(), chapters: 21 },
        Book { id: 1007, name: "Ignatius to Magnesians".into(), abbreviation: "IGNMAG".into(), chapters: 15 },
        Book { id: 1008, name: "Ignatius to Trallians".into(), abbreviation: "IGNTRALL".into(), chapters: 13 },
        Book { id: 1009, name: "Ignatius to Romans".into(), abbreviation: "IGNROM".into(), chapters: 10 },
        Book { id: 1010, name: "Ignatius to Philadelphians".into(), abbreviation: "IGNPHLD".into(), chapters: 11 },
        Book { id: 1011, name: "Ignatius to Smyrnaeans".into(), abbreviation: "IGNSMYRN".into(), chapters: 13 },
        Book { id: 1012, name: "Ignatius to Polycarp".into(), abbreviation: "IGNPOL".into(), chapters: 8 },
        Book { id: 1013, name: "Shepherd of Hermas".into(), abbreviation: "HERM".into(), chapters: 114 },
        Book { id: 1014, name: "Polycarp to Philippians".into(), abbreviation: "POLPHIL".into(), chapters: 14 },
        Book { id: 1015, name: "Martyrdom of Polycarp".into(), abbreviation: "MARTPOL".into(), chapters: 22 },
    ]
}
