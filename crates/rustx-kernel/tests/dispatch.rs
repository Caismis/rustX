use rustx_kernel::{Admission, Dispatch, Foreground, Schedule, dispatch};

#[test]
fn dispatch_correspondence() {
    let mut oracle = include!("../formal/dispatch.inc").into_iter();
    let bits = [false, true];
    for stopped in bits {
        for inbox in bits {
            let input = Admission { stopped, inbox };
            for task in [
                Foreground::Vacant,
                Foreground::Runnable,
                Foreground::Cancelled,
            ] {
                for job in [Schedule::None, Schedule::Ready, Schedule::Claimed] {
                    let actual = dispatch(input, task, job);
                    assert_eq!(actual, oracle.next().unwrap(), "{input:?} {task:?} {job:?}");
                }
            }
        }
    }
    assert_eq!(oracle.next(), None);
}
