#[path = "../fast_alloc.rs"]
mod fast_alloc;

#[global_allocator]
static GLOBAL: fast_alloc::FastAlloc = fast_alloc::FastAlloc;

fn main() {
    deckgym::protocol::bot::run();
}
