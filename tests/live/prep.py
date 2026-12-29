import sys, os; sys.path.insert(0, os.environ.get('SUTRA_ACCEPTANCE', '../acceptance'))
import acceptance as ac, os
ac.WORK=os.getcwd(); ac.MED=ac.OUT=os.getcwd()+'/media'; os.makedirs(ac.MED,exist_ok=True)
