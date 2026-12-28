//! External address books.

use crate::books::BookForm;

#[test]
fn address_book_form_makes_a_book() {
    let mut form = BookForm::default();
    assert!(!form.complete());
    form.url = "http://dav.example.org/".into();
    assert!(!form.complete(), "only TLS");
    form.url = " https://dav.example.org:8443/books/ ".into();
    form.password = "left over".into();
    assert!(form.complete());
    let book = form.book();
    // Named after the server if the user gave no name; no password without a user.
    assert_eq!((book.name.as_str(), book.url.as_str(), book.kind.as_str(), book.login()), ("dav.example.org", "https://dav.example.org:8443/books/", "carddav", None));
    form.name = " Kunden ".into();
    form.user = " bob ".into();
    let again = form.book();
    assert_eq!((again.name.as_str(), again.login()), ("Kunden", Some(("bob", "left over"))));
    assert_ne!(book.id, again.id);
    assert_eq!(BookForm::edit(&again).book().login(), again.login());
}

#[test]
fn address_book_form_completes_a_domain() {
    let address = |url: &str| BookForm { url: url.into(), ..BookForm::default() }.address();
    let full = |url: &str| Some(url.to_string());
    assert_eq!(address(" dav.example.org "), full("https://dav.example.org/.well-known/carddav"));
    assert_eq!(address("dav.example.org/"), full("https://dav.example.org/.well-known/carddav"));
    assert_eq!(address("dav.example.org:8443"), full("https://dav.example.org:8443/.well-known/carddav"));
    // A path stays as it is, and so does an address that is complete.
    assert_eq!(address("dav.example.org/books/"), full("https://dav.example.org/books/"));
    assert_eq!(address("https://dav.example.org"), full("https://dav.example.org"));
    for none in ["", "  ", "https://", "http://dav.example.org", "ftp://dav.example.org", "/books", ":8443", "bob@example.org", "my server"] {
        assert_eq!(address(none), None, "{none:?}");
    }
    // The form shows the full address when the book is edited; the name is the domain.
    let book = BookForm { url: "dav.example.org".into(), ..BookForm::default() }.book();
    assert_eq!((book.name.as_str(), BookForm::edit(&book).url.as_str()), ("dav.example.org", "https://dav.example.org/.well-known/carddav"));
}
