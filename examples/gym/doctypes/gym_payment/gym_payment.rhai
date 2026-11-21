// Payments are taken from active members; the amount defaults to their
// plan's monthly fee.
fn validate(doc) {
    let status = loom_db_get_value("Gym Member", doc.member, "status");
    if status != "Active" {
        throw("Payments can only be taken from active members");
    }
    if doc.amount == () || doc.amount == "" {
        let plan = loom_db_get_value("Gym Member", doc.member, "plan");
        doc.amount = loom_db_get_value("Gym Plan", plan, "monthly_fee");
    }
    if decimal(doc.amount) <= decimal(0) {
        throw("The amount must be more than zero");
    }
    doc
}
