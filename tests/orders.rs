//! The orders that the user writes.

use sniparinject_game_veloren::edit::Order;

#[test]
fn reads_the_orders() {
    let order = |line| Order::parse(line).ok();
    assert_eq!(order("say hi all"), Some(Order::Say("hi all".to_owned())));
    assert_eq!(order("show hi"), Some(Order::Show("hi".to_owned())));
    assert_eq!(order(" drop bad "), Some(Order::Drop("bad".to_owned())));
    assert_eq!(
        order("change a cat => dog"),
        Some(Order::Change("a cat".to_owned(), "dog".to_owned()))
    );
    assert_eq!(order("hunt"), Some(Order::Hunt));
    assert_eq!(order("rest"), Some(Order::Rest));
    for wrong in [
        "",
        "hunt boars",
        "say",
        "hello",
        "change cat",
        "change => dog",
    ] {
        assert_eq!(order(wrong), None, "{wrong}");
    }
}
