// Round-robin batches keep testing every discovered story as the catalog grows.
macro_rules! story_batches {
    ($check:ident) => {
        mod story_sources {
            #[test]
            fn batch_1() {
                super::$check(0, 8);
            }

            #[test]
            fn batch_2() {
                super::$check(1, 8);
            }

            #[test]
            fn batch_3() {
                super::$check(2, 8);
            }

            #[test]
            fn batch_4() {
                super::$check(3, 8);
            }

            #[test]
            fn batch_5() {
                super::$check(4, 8);
            }

            #[test]
            fn batch_6() {
                super::$check(5, 8);
            }

            #[test]
            fn batch_7() {
                super::$check(6, 8);
            }

            #[test]
            fn batch_8() {
                super::$check(7, 8);
            }
        }
    };
}

pub(crate) use story_batches;
