// Line amounts and the total. Rhai's `for x in array` iterates over copies,
// so rows are updated by index.
fn before_save(doc) {
    let total = decimal(0);
    for i in 0..doc.items.len() {
        let amount = doc.items[i].rate * doc.items[i].qty;
        doc.items[i].amount = amount;
        total += amount;
    }
    doc.grand_total = total;
    doc
}
