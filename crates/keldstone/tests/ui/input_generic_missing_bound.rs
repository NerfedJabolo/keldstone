use keldstone::Input;

struct NotInput;

#[derive(Input)]
struct Page<T> {
    #[input(body)]
    body: T,
}

fn main() {
    let _ = Page::<NotInput>::contract();
}
